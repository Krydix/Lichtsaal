<template>
    <section class="page request-browser">
        <div class="page-heading library-heading">
            <div>
                <p class="eyebrow">{{ section === "activity" ? "Request queue" : "Request something new" }}</p>
                <h1>{{ title }}</h1>
                <p v-if="section !== 'activity'" class="request-heading-copy">
                    {{
                        submitted && !loading
                            ? `Results for “${submitted}”`
                            : `Popular ${title.toLowerCase()} to discover`
                    }}
                </p>
            </div>
            <form
                v-if="section !== 'activity'"
                class="library-tools request-tools search-dock"
                role="search"
                @submit.prevent="search"
            >
                <SearchField
                    ref="requestSearch"
                    v-model="query"
                    :aria-label="`Search requestable ${title.toLowerCase()}`"
                    :placeholder="`Search ${title.toLowerCase()}`"
                    @update:model-value="onQueryEdit"
                />
                <ChoicePicker v-model="qualityProfile" label="Quality to request" :options="qualityChoices" />
                <button
                    class="button primary dock-action"
                    aria-label="Search requests"
                    :disabled="loading || !query.trim()"
                    @mousedown.prevent
                >
                    <UiIcon name="search" /><span>{{ loading && query ? "Searching…" : "Search" }}</span>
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

        <p v-if="!canManage" class="notice">
            You can request titles. A household member chooses and approves downloads.
        </p>
        <div v-if="canManage && vpn && !vpn.gateOpen" class="notice vpn-banner" role="status">
            <div>
                <strong>Downloads are blocked.</strong>
                <span>{{ vpn.reason || "The VPN is not protecting downloads right now." }}</span>
            </div>
            <button
                v-if="access.admin && !access.nativeSettings"
                class="button secondary small"
                type="button"
                @click="emit('open-settings')"
            >
                {{ vpn.configured ? "VPN settings" : "Set up VPN" }}
            </button>
        </div>
        <div v-if="error" class="notice error-text request-error" role="alert">
            <span>{{ error }}</span>
            <button class="text-button" @click="retry">Try again</button>
        </div>
        <p v-if="message" class="notice request-success" role="status">{{ message }}</p>

        <section
            v-if="section === 'activity' && monitors.length"
            class="request-activity"
            aria-label="Release monitors"
        >
            <h2>Monitoring</h2>
            <article v-for="m in monitors" :key="m.id" class="request-activity-item">
                <span class="request-activity-icon" aria-hidden="true">
                    <svg class="ui-icon" viewBox="0 0 24 24">
                        <path :d="m.media.type === 'movie' ? ICON_FILM : ICON_TV" />
                    </svg>
                </span>
                <div class="request-activity-title">
                    <strong>{{ m.title }}</strong>
                    <small>{{ monitorLabel(m) }} · {{ qualityLabel(m.qualityProfile) }}</small>
                </div>
                <span class="request-state">{{ m.matched }} found</span>
                <div v-if="canManage" class="request-activity-actions">
                    <button class="button secondary small" :disabled="monitorBusy" @click="manageMonitor(m, true)">
                        Check now
                    </button>
                    <button class="button secondary small" :disabled="monitorBusy" @click="manageMonitor(m)">
                        Stop monitoring
                    </button>
                </div>
                <label v-if="canManage && m.qualityProfile === '1080p'" class="request-activity-hint">
                    <input
                        type="checkbox"
                        :checked="m.upgrades"
                        :disabled="monitorBusy"
                        @change="manageMonitor(m, true, null, !m.upgrades)"
                    />
                    Upgrade this monitor’s 720p or 1080i copies to 1080p. Keep both files.
                </label>
                <p class="request-activity-hint">
                    {{ m.summary
                    }}<template v-if="m.lastCheck">
                        · Last check {{ monitorTime(m.lastCheck) }} · Next {{ monitorTime(m.nextCheck) }}</template
                    >
                </p>
            </article>
            <h2 v-if="visibleRequests.length">Requests</h2>
        </section>

        <div v-if="section === 'activity' && visibleRequests.length" class="request-activity">
            <article
                v-for="(item, activityIndex) in visibleRequests"
                :key="item.id"
                :data-tv-index="activityIndex"
                class="request-activity-item"
                :data-state="item.status"
            >
                <span class="request-activity-icon" aria-hidden="true">
                    <svg class="ui-icon" viewBox="0 0 24 24">
                        <path :d="item.media.type === 'movie' ? ICON_FILM : ICON_TV" />
                    </svg>
                </span>
                <div class="request-activity-title">
                    <strong>{{ item.title }}</strong>
                    <small>{{ scopeLabel(item) }} · {{ qualityLabel(item.qualityProfile) }}</small>
                </div>
                <span class="request-state" :data-state="item.status">{{ requestStateLabel(item) }}</span>
                <div class="request-activity-actions">
                    <button
                        v-if="canManage && canSearchReleases(item)"
                        class="button secondary small"
                        :disabled="releaseSearching === item.id || !vpnOpen"
                        :title="vpnOpen ? '' : 'Searching needs the VPN'"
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
                        v-if="canManage && canWatch(item)"
                        class="button small"
                        :disabled="watchStarting === item.id"
                        @click="watchNow(item)"
                    >
                        {{ watchStarting === item.id ? "Starting…" : "Play now" }}
                    </button>
                    <button
                        v-if="item.status === 'available' || item.status === 'seeding'"
                        class="button secondary small"
                        @click="emit('open-library', item.media.type === 'movie' ? 'movies' : 'tvshows')"
                    >
                        Open library
                    </button>
                    <button
                        v-if="canManage && item.status === 'failed'"
                        class="button small"
                        :disabled="retrying === item.id"
                        @click="retryRequest(item)"
                    >
                        {{ retrying === item.id ? "Trying…" : "Try again" }}
                    </button>
                    <button
                        v-if="canManage && canCancel(item)"
                        class="button secondary small request-cancel"
                        :disabled="cancelling === item.id"
                        @click="cancel(item)"
                    >
                        {{ cancelling === item.id ? "Cancelling…" : "Cancel" }}
                    </button>
                </div>

                <p v-if="requestHint(item)" class="request-activity-hint">{{ requestHint(item) }}</p>
                <p v-if="requestProblem(item)" class="request-activity-problem" role="alert">
                    {{ requestProblem(item) }}
                </p>

                <section
                    v-if="watching && watching.requestId === item.id"
                    class="request-download-panel request-watch-panel"
                    :data-state="watching.phase"
                    aria-live="polite"
                >
                    <div class="request-download-heading">
                        <strong>{{ watchHeading(watching) }}</strong>
                        <span>{{ watching.message }}</span>
                    </div>
                    <div
                        v-if="!['playing', 'failed'].includes(watching.phase)"
                        class="request-download-progress"
                        role="progressbar"
                        :aria-label="`Getting ${item.title} ready to play`"
                        aria-valuemin="0"
                        aria-valuemax="100"
                        :aria-valuenow="Math.round((watching.bufferProgress || 0) * 100)"
                    >
                        <span :style="{ width: `${Math.min(100, (watching.bufferProgress || 0) * 100)}%` }"></span>
                    </div>
                    <p v-if="watching.warning" class="request-activity-problem" role="alert">{{ watching.warning }}</p>
                    <small v-if="watchDetail(watching)" class="request-download-name">{{
                        watchDetail(watching)
                    }}</small>
                    <div v-if="canManage" class="request-watch-actions">
                        <button
                            v-if="watching.canPlayNow && watching.phase !== 'ready'"
                            class="button secondary small"
                            :disabled="watchBusy"
                            @click="playAnyway"
                        >
                            Play anyway
                        </button>
                        <button class="button secondary small" :disabled="watchBusy" @click="stopWatch">
                            {{
                                ["playing", "failed"].includes(watching.phase)
                                    ? "Dismiss"
                                    : "Keep downloading, don’t play"
                            }}
                        </button>
                    </div>
                </section>

                <section
                    v-if="showDownload(item)"
                    class="request-download-panel"
                    :data-state="requestDownload(item).state"
                >
                    <div class="request-download-heading">
                        <strong>{{ formatPercent(requestDownload(item).progress) }}</strong>
                        <span>{{ downloadSummary(requestDownload(item)) }}</span>
                    </div>
                    <div
                        class="request-download-progress"
                        role="progressbar"
                        :aria-label="`Download progress for ${item.title}`"
                        aria-valuemin="0"
                        aria-valuemax="100"
                        :aria-valuenow="Math.round((requestDownload(item).progress || 0) * 100)"
                    >
                        <span
                            :style="{ width: `${Math.min(100, (requestDownload(item).progress || 0) * 100)}%` }"
                        ></span>
                    </div>
                    <small class="request-download-name">{{
                        requestDownload(item).name || "Getting file list…"
                    }}</small>
                </section>

                <section v-if="releaseErrors[item.id]" class="request-release-panel notice error-text">
                    {{ releaseErrors[item.id] }}
                </section>
                <section v-else-if="canManage && showReleases(item)" class="request-release-panel">
                    <div class="request-release-summary">
                        <div>
                            <strong>{{ releaseHeading(item) }}</strong>
                            <small>{{ releaseSummary(item) }}</small>
                        </div>
                    </div>
                    <p v-if="indexerNote(releaseSearches[item.id])" class="request-indexer-note">
                        {{ indexerNote(releaseSearches[item.id]) }}
                    </p>
                    <p
                        v-for="indexer in failedIndexers(releaseSearches[item.id])"
                        :key="indexer.indexerId"
                        class="request-indexer-error"
                    >
                        {{ indexer.indexerName }}: {{ indexer.error }}
                    </p>
                    <div v-if="releaseRows(item).length" class="request-release-list">
                        <article
                            v-for="(candidate, index) in releaseRows(item)"
                            :key="candidate.id"
                            class="request-release-candidate"
                            :class="{ rejected: !candidate.decision.accepted }"
                        >
                            <div class="request-release-title">
                                <div class="request-release-chips">
                                    <span v-if="index === 0 && candidate.decision.accepted" class="chip best"
                                        >Best match</span
                                    >
                                    <span v-for="chip in releaseChips(candidate)" :key="chip" class="chip">{{
                                        chip
                                    }}</span>
                                </div>
                                <strong>{{ candidate.title }}</strong>
                                <small>
                                    {{ formatBytes(candidate.size) }} · {{ candidate.seeders }}
                                    {{ candidate.seeders === 1 ? "seeder" : "seeders" }} · {{ candidate.indexerName }}
                                </small>
                                <small v-if="rejectionReason(candidate)" class="request-release-reason">
                                    Not suitable: {{ rejectionReason(candidate) }}
                                </small>
                            </div>
                            <button
                                v-if="candidate.decision.accepted"
                                class="button request-select-release"
                                :class="index === 0 ? 'primary' : 'secondary'"
                                :disabled="Boolean(selectingRelease) || item.status !== 'searching' || !vpnOpen"
                                :title="vpnOpen ? '' : 'Downloading needs the VPN'"
                                @click="selectRelease(item, candidate)"
                            >
                                {{ selectingRelease === candidate.id ? "Starting…" : "Download" }}
                            </button>
                            <details>
                                <summary>How it was rated ({{ candidate.decision.score }} points)</summary>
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
                        Nothing suitable was found. Try “Search again” in a while, or request another quality.
                    </p>
                    <div class="request-release-more">
                        <button
                            v-if="hiddenAcceptedCount(item)"
                            class="text-button"
                            type="button"
                            @click="setReleaseList(item.id, { more: true })"
                        >
                            Show {{ hiddenAcceptedCount(item) }} more
                        </button>
                        <button
                            v-if="rejectedReleases(item).length"
                            class="text-button"
                            type="button"
                            @click="setReleaseList(item.id, { rejected: !releaseList(item.id).rejected })"
                        >
                            {{
                                releaseList(item.id).rejected
                                    ? "Hide unsuitable releases"
                                    : `Show ${rejectedReleases(item).length} unsuitable`
                            }}
                        </button>
                    </div>
                </section>

                <details v-if="hasTechnicalDetails(item)" class="request-technical">
                    <summary>Details</summary>
                    <dl>
                        <template v-if="selectedReleaseTitle(item)">
                            <dt>Release</dt>
                            <dd>{{ selectedReleaseTitle(item) }}</dd>
                        </template>
                        <template v-if="requestDownload(item)">
                            <dt>Download</dt>
                            <dd>
                                {{ statusLabel(requestDownload(item).state) }} ·
                                {{ formatBytes(requestDownload(item).completedBytes) }} of
                                {{ formatBytes(requestDownload(item).totalBytes) }}
                            </dd>
                        </template>
                        <template v-if="requestImport(item)">
                            <dt>Library files</dt>
                            <dd>
                                <span v-for="file in requestImport(item).files" :key="file.id" class="request-file">
                                    {{ file.relativePath }} · {{ formatBytes(file.length) }}
                                </span>
                                <span v-if="!requestImport(item).files.length">{{
                                    statusLabel(requestImport(item).state)
                                }}</span>
                            </dd>
                        </template>
                        <template v-if="requestJob(item)">
                            <dt>Start of download</dt>
                            <dd>
                                {{ statusLabel(requestJob(item).status) }} · attempt {{ requestJob(item).attempts }} of
                                {{ requestJob(item).maxAttempts }}
                            </dd>
                        </template>
                        <dt>Requested</dt>
                        <dd>{{ formatDateTime(item.createdAt) }}</dd>
                    </dl>
                </details>
            </article>
        </div>

        <div v-else-if="section !== 'activity' && results.length" class="poster-grid request-grid" aria-live="polite">
            <article
                v-for="(item, index) in results"
                :key="`${item.media.source}:${item.media.id}`"
                :data-tv-index="index"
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
                        <span v-else aria-hidden="true"
                            ><svg class="ui-icon" viewBox="0 0 24 24">
                                <path :d="item.media.type === 'movie' ? ICON_FILM : ICON_TV" /></svg
                        ></span>
                        <span v-if="item.inLibrary" class="request-availability">Available</span>
                        <span v-else-if="item.requestId" class="request-availability requested">{{
                            item.media.type === "movie" ? "Already requested" : "Has requests"
                        }}</span>
                        <span class="request-detail-hint" aria-hidden="true">Details</span>
                    </span>
                    <span class="request-card-copy">
                        <strong>{{ item.title }}</strong>
                        <small>{{ item.year || "\u00a0" }}</small>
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

        <div v-else-if="!loading && (section !== 'activity' || !monitors.length)" class="empty-state request-empty">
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
                    <button class="request-dialog-close" aria-label="Close details" @click="closeDetails">
                        <svg class="ui-icon" viewBox="0 0 24 24"><path d="M6 6l12 12 M18 6 6 18" /></svg>
                    </button>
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
                            <svg class="ui-icon" viewBox="0 0 24 24">
                                <path :d="selected.media.type === 'movie' ? ICON_FILM : ICON_TV" />
                            </svg>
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
                            <div class="request-quality">
                                <span>Quality</span>
                                <ChoicePicker
                                    v-model="qualityProfile"
                                    label="Request quality profile"
                                    :options="qualityChoices"
                                />
                            </div>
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

                        <div
                            v-if="
                                canManage &&
                                selected.releasePicker &&
                                (selected.media.type === 'tv' || !selected.inLibrary || currentMonitor())
                            "
                            class="monitor-strip"
                        >
                            <div>
                                <strong>{{ selected.media.type === "tv" ? "New episodes" : "Release monitor" }}</strong>
                                <small v-if="currentMonitor()"
                                    >{{ qualityLabel(currentMonitor().qualityProfile) }} ·
                                    {{ currentMonitor().summary }}</small
                                >
                                <small v-else
                                    >{{
                                        selected.media.type === "tv"
                                            ? "Episodes airing from today."
                                            : "Check every 30 minutes."
                                    }}
                                    {{ monitorAction }}</small
                                >
                            </div>
                            <button
                                class="button secondary small"
                                :disabled="monitorBusy"
                                @click="manageMonitor(currentMonitor())"
                            >
                                {{
                                    currentMonitor()
                                        ? "Stop monitoring"
                                        : selected.media.type === "tv"
                                          ? "Follow new episodes"
                                          : "Monitor release"
                                }}
                            </button>
                        </div>
                        <p v-if="monitorError" class="notice error-text" role="alert">{{ monitorError }}</p>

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
                                    <div v-if="canManage && selected.releasePicker" class="monitor-strip">
                                        <div>
                                            <strong>Missing episodes</strong>
                                            <small v-if="currentMonitor(season.number)"
                                                >{{ qualityLabel(currentMonitor(season.number).qualityProfile) }} ·
                                                {{ currentMonitor(season.number).summary }}</small
                                            >
                                            <small v-else
                                                >Includes past and future episodes in this season.
                                                {{ monitorAction }}</small
                                            >
                                        </div>
                                        <button
                                            class="button secondary small"
                                            :disabled="monitorBusy"
                                            @click="manageMonitor(currentMonitor(season.number), false, season.number)"
                                        >
                                            {{ currentMonitor(season.number) ? "Stop monitoring" : "Monitor missing" }}
                                        </button>
                                    </div>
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
                                        v-for="(episode, index) in seasonData[season.number]?.episodes ?? []"
                                        v-else
                                        :key="episode.number"
                                        :data-tv-index="index"
                                        data-tv-row="episodes"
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
                    <footer class="request-return">
                        <button type="button" class="button secondary" @click="closeDetails">
                            <UiIcon name="chevron-left" /> Back to results
                        </button>
                    </footer>
                </section>
            </div>
        </Teleport>
    </section>
</template>

<script setup>
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import ChoicePicker from "./ChoicePicker.vue";
import SearchField from "./SearchField.vue";
import UiIcon from "./UiIcon.js";
import { browse, card, details } from "../screen.js";
import { readPreference, writePreference } from "../preferences.js";
import { api } from "../api.js";

const props = defineProps({
    catalogMemory: { type: Map, required: true },
    section: {
        type: String,
        default: "movies",
        validator: value => ["movies", "tvshows", "activity"].includes(value),
    },
});
const emit = defineEmits(["open-activity", "open-library", "open-settings"]);

const ICON_FILM = "M4 5h16v14H4z M8 5v14 M16 5v14 M4 9.5h4 M4 14.5h4 M16 9.5h4 M16 14.5h4";
const ICON_TV = "M4 7.5h16v11H4z M9 4l3 3.5L15 4";
/** Accepted releases shown before "Show more". */
const RELEASE_PREVIEW = 4;

// Keep at most one result set per catalog for the current paired session.
// Drafts are separate from submitted terms so cycling never submits a search.
function catalogPage(section) {
    if (!props.catalogMemory.has(section)) {
        props.catalogMemory.set(section, { draft: "", term: "", items: [], expires: 0 });
    }
    return props.catalogMemory.get(section);
}
const query = ref("");
const requestSearch = ref(null);
const submitted = ref("");
const qualityChoices = [
    { value: "1080p", label: "1080p" },
    { value: "4k", label: "4K" },
    { value: "any", label: "Any quality" },
];
const qualityProfile = ref(readQualityProfile());
const results = ref([]);
const requests = ref([]);
const monitors = ref([]);
const monitorBusy = ref(false);
const monitorError = ref("");
const monitorAction = computed(() =>
    selected.value?.releasePicker === "manual"
        ? "Review matches in Activity."
        : `Download ${qualityLabel(qualityProfile.value)} matches automatically.`,
);
function currentMonitor(season = null) {
    return selected.value?.monitors?.find(item => item.season === season);
}
function monitorLabel(m) {
    if (m.media.type === "movie") return "Movie";
    return m.season === null ? "New episodes" : seasonName(m.season);
}
function monitorTime(value) {
    return new Date(value).toLocaleString(undefined, {
        month: "short",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit",
    });
}
async function manageMonitor(m, check = false, season = null, upgrades) {
    if (monitorBusy.value || !canManage.value) return;
    const generation = detailGeneration;
    monitorBusy.value = true;
    monitorError.value = "";
    try {
        if (m && check) await api.checkMonitor(m.id, upgrades);
        else if (m) await api.stopMonitor(m.id);
        else await api.followRelease({ media: selected.value.media, qualityProfile: qualityProfile.value, season });
        if (disposed) return;
        if (generation === detailGeneration && selected.value) await loadDetails();
        if (props.section === "activity") await loadActivity();
    } catch (caught) {
        if (generation === detailGeneration && selected.value) monitorError.value = caught.message;
        else error.value = caught.message;
    } finally {
        monitorBusy.value = false;
    }
}
const loading = ref(false);
const requesting = ref("");
const cancelling = ref("");
const retrying = ref("");
const releaseSearching = ref("");
const selectingRelease = ref("");
const releaseSearches = ref({});
const releaseErrors = ref({});
const jobs = ref([]);
const downloads = ref([]);
const imports = ref([]);
const kodiScans = ref([]);
const clearedRequestIds = ref(readClearedRequestIds());
const releaseLists = ref({});
const error = ref("");
const message = ref("");
import { identity as access } from "../stores/pairing.ts";
const canManage = computed(() => access.value.admin || access.value.household);
const vpn = ref(null);
// Until the first status arrives nothing is known, so nothing is disabled.
const vpnOpen = computed(() => !vpn.value || vpn.value.gateOpen);
async function refreshVpn() {
    try {
        vpn.value = await api.vpnStatus();
    } catch {
        // Keep the last known state; the next poll retries.
    }
}
refreshVpn();
const vpnTimer = window.setInterval(() => {
    if (!document.hidden) void refreshVpn();
}, 15000);
const selected = ref(null);
const detailLoading = ref(false);
const detailError = ref("");
const dialogPanel = ref(null);
const openSeason = ref(null);
const seasonData = ref({});
const seasonErrors = ref({});
const seasonLoading = ref(null);
let detailOpener = null;
let activityTimer = null,
    activityDeadline = 0;
let activityController;
let activityEvents;
let disposed = false;
let dirty = false;
let detailGeneration = 0;
// The film being played while it downloads, if any (see "Play now" below).
const watching = ref(null);
const watchStarting = ref("");
const watchBusy = ref(false);
let watchTimer = null;
function stopActivity() {
    clearTimeout(activityTimer);
    activityTimer = null;
    activityEvents?.close();
    activityEvents = null;
    activityController?.abort();
    activityController = null;
    dirty = false;
    clearTimeout(watchTimer);
    watchTimer = null;
}
function startActivity() {
    if (disposed || document.hidden || props.section !== "activity") return;
    stopActivity();
    if ("EventSource" in window) {
        activityEvents = new EventSource("/api/media/v1/events?live=1");
        activityEvents.onmessage = () => scheduleActivityRefresh(500);
        activityEvents.onopen = () => scheduleActivityRefresh(500);
        activityEvents.onerror = () => scheduleActivityRefresh(5000);
    }
    void loadActivity();
    void refreshWatch();
}
function visibility() {
    if (document.hidden) stopActivity();
    else {
        startActivity();
        void refreshVpn();
    }
}
document.addEventListener("visibilitychange", visibility);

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
    return submitted.value ? "No matching titles" : `No ${title.value.toLowerCase()} to show`;
});
const emptyMessage = computed(() => {
    if (props.section === "activity") {
        return clearedPastCount.value
            ? "Use Show cleared above to restore them to this view."
            : "Requested, downloading, and recently available media will appear here.";
    }
    if (submitted.value) return "Try another title or clear the search to return to Discover.";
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

function screenPage(anchor) {
    const section = "Requests · " + title.value;
    if (selected.value) {
        const season = openSeason.value;
        return details(
            section + (season != null ? " · Season " + season : ""),
            selected.value,
            seasonData.value[season]?.episodes || [],
            anchor,
        );
    }
    if (props.section === "activity")
        return browse(section, visibleRequests.value, anchor.index, false, item =>
            card({ title: item.title }, requestStateLabel(item)),
        );
    return browse(section, results.value, anchor.index);
}
defineExpose({ screenPage });

let pendingCatalog;
async function catalog(term = "") {
    if (disposed || props.section === "activity") return;
    pendingCatalog?.abort();
    const page = catalogPage(props.section);
    submitted.value = term;
    if (page.term !== term) {
        page.term = term;
        page.items = [];
        page.expires = 0;
    }
    const { signal } = (pendingCatalog = new AbortController());
    loading.value = true;
    error.value = "";
    message.value = "";
    try {
        const payload = await (term
            ? api.mediaCatalog(term, mediaType.value, signal)
            : api.discoverMedia(mediaType.value, 24, signal));
        if (signal.aborted) return;
        page.items = payload.items ?? [];
        page.expires = Date.now() + 10000;
        results.value = page.items;
    } catch (caught) {
        if (!signal.aborted) {
            error.value = `Couldn’t load ${title.value.toLowerCase()}. ${caught.message}`;
            results.value = [];
        }
    } finally {
        if (!signal.aborted) loading.value = false;
    }
}
function search() {
    requestSearch.value?.blur();
    if (!query.value.trim()) return;
    window.scrollTo({ top: 0, behavior: "instant" });
    return catalog(query.value.trim());
}

function onQueryEdit(value) {
    if (value) return;
    window.scrollTo({ top: 0, behavior: "instant" });
    if (submitted.value) return catalog();
}

function readQualityProfile() {
    const stored = readPreference("quality-profile");
    return ["1080p", "4k", "any"].includes(stored) ? stored : "1080p";
}

function readClearedRequestIds() {
    try {
        const value = JSON.parse(readPreference("cleared-media-requests") ?? "[]");
        return new Set(Array.isArray(value) ? value.filter(id => typeof id === "string") : []);
    } catch {
        return new Set();
    }
}

function persistClearedRequestIds() {
    writePreference("cleared-media-requests", JSON.stringify([...clearedRequestIds.value]));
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
    monitorError.value = "";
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
    const generation = ++detailGeneration;
    const identity = `${selected.value.media.type}:${selected.value.media.id}`;
    detailLoading.value = true;
    detailError.value = "";
    try {
        const payload = await api.mediaDetails(selected.value.media.type, selected.value.media.id);
        const details = payload.item ?? payload;
        if (
            generation !== detailGeneration ||
            `${selected.value?.media?.type}:${selected.value?.media?.id}` !== identity
        )
            return;
        selected.value = { ...selected.value, ...details, media: details.media ?? selected.value.media };
    } catch (caught) {
        if (generation === detailGeneration) detailError.value = `Couldn’t load full details. ${caught.message}`;
    } finally {
        if (generation === detailGeneration) detailLoading.value = false;
    }
}

function closeDetails() {
    detailGeneration++;
    detailLoading.value = false;
    seasonLoading.value = null;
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
    const focusable = [...dialogPanel.value.querySelectorAll("button:not(:disabled), [tabindex='0']")].filter(
        element => element.getClientRects().length,
    );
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
    const generation = detailGeneration;
    seasonLoading.value = number;
    seasonErrors.value = { ...seasonErrors.value, [number]: "" };
    try {
        const payload = await api.mediaSeason(selected.value.media.id, number);
        if (generation !== detailGeneration) return;
        seasonData.value = { ...seasonData.value, [number]: payload.season ?? payload };
    } catch (caught) {
        if (generation !== detailGeneration) return;
        seasonErrors.value = { ...seasonErrors.value, [number]: `Couldn’t load this season. ${caught.message}` };
    } finally {
        if (generation === detailGeneration && seasonLoading.value === number) seasonLoading.value = null;
    }
}

async function requestMedia(item, scope) {
    if (requesting.value || (item.media.type === "movie" && (item.inLibrary || item.requestId))) return;
    const page = catalogPage(props.section);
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
        page.items = page.items.map(candidate =>
            sameMedia(candidate, item) ? { ...candidate, requestId } : candidate,
        );
        if (props.catalogMemory.get(props.section) === page) results.value = page.items;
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
    if (disposed || props.section !== "activity" || document.hidden) return;
    if (activityController) {
        dirty = true;
        return;
    }
    const controller = (activityController = new AbortController());
    const { signal } = controller;
    if (!silent) {
        loading.value = true;
        error.value = "";
        message.value = "";
    }
    try {
        const snapshot = await api.activity(signal);
        if (signal.aborted) return;
        requests.value = snapshot.requests ?? [];
        monitors.value = snapshot.monitors ?? [];
        jobs.value = snapshot.jobs ?? [];
        downloads.value = snapshot.downloads ?? [];
        imports.value = snapshot.imports ?? [];
        kodiScans.value = snapshot.scans ?? [];
        const searchable = requests.value.filter(
            item =>
                canManage.value &&
                !releaseSearches.value[item.id] &&
                item.scope.kind !== "show" &&
                (Boolean(item.selectedReleaseId) ||
                    ["searching", "release_selected", "awaiting_vpn"].includes(item.status)),
        );
        const searches = await Promise.allSettled(searchable.map(item => api.latestMediaReleases(item.id)));
        if (signal.aborted) return;
        const restored = { ...releaseSearches.value };
        searches.forEach((result, index) => {
            if (result.status === "fulfilled") restored[searchable[index].id] = result.value;
        });
        releaseSearches.value = restored;
    } catch (caught) {
        if (!silent && !signal.aborted) {
            error.value = `Couldn’t load request activity. ${caught.message}`;
            requests.value = [];
        }
    } finally {
        if (activityController === controller) {
            activityController = null;
            if (!silent) loading.value = false;
            if (dirty) {
                dirty = false;
                scheduleActivityRefresh(350);
            } else if (monitors.value.length || requests.value.some(isActive) || !activityEvents)
                scheduleActivityRefresh(activityEvents?.readyState === 1 ? 15000 : 5000);
        }
    }
}

function scheduleActivityRefresh(delay) {
    if (disposed || document.hidden || props.section !== "activity") return;
    if (activityController) {
        dirty = true;
        return;
    }
    if (activityTimer && Date.now() + delay >= activityDeadline) return;
    activityDeadline = Date.now() + delay;
    clearTimeout(activityTimer);
    activityTimer = setTimeout(() => {
        activityTimer = null;
        void loadActivity(true);
    }, delay);
}

// --- Play now: watch a film while it downloads --------------------------------

function canWatch(item) {
    if (!["movie", "episode"].includes(item.scope.kind)) return false;
    if (watching.value?.requestId === item.id && watching.value.phase !== "failed") return false;
    return !["kodi_scanning", "seeding", "available", "failed", "cancelled", "importing"].includes(item.status);
}

function scheduleWatch(delay = 1000) {
    clearTimeout(watchTimer);
    watchTimer = null;
    if (disposed || document.hidden || props.section !== "activity") return;
    watchTimer = setTimeout(refreshWatch, delay);
}

async function refreshWatch() {
    try {
        watching.value = (await api.watchStatus()).watch ?? null;
    } catch {
        // The activity list reports connection problems; keep the last status until the next try.
    }
    // A finished session changes nothing any more; an absent one is checked for now and then.
    const settled = !watching.value || ["playing", "failed"].includes(watching.value.phase);
    scheduleWatch(settled ? 10000 : 1000);
}

async function watchAction(action, failure) {
    watchBusy.value = true;
    error.value = "";
    try {
        watching.value = (await action()).watch ?? null;
    } catch (caught) {
        error.value = `${failure} ${caught.message}`;
    } finally {
        watchBusy.value = false;
        scheduleWatch();
    }
}

async function watchNow(item) {
    watchStarting.value = item.id;
    await watchAction(() => api.watchMediaRequest(item.id), `Couldn’t start ${item.title}.`);
    watchStarting.value = "";
    scheduleActivityRefresh(500);
}

const playAnyway = () => watchAction(api.watchPlayNow, "Couldn’t start the player.");
const stopWatch = () => watchAction(api.stopWatching, "Couldn’t stop waiting.");

function watchHeading(status) {
    return (
        {
            searching: "Finding a release",
            waiting_vpn: "Waiting for the VPN",
            preparing: "Starting",
            buffering: formatPercent(status.bufferProgress),
            slow: "Better to wait",
            stalled: "Nothing arriving",
            ready: "Ready",
            playing: "Playing",
            failed: "Couldn’t play",
        }[status.phase] ?? ""
    );
}

function watchDetail(status) {
    if (!status.totalBytes || ["playing", "failed"].includes(status.phase)) return "";
    const parts = [`${formatPercent(status.downloadProgress)} downloaded`];
    if (status.downloadRate) parts.push(`${(status.downloadRate / 1048576).toFixed(1)} MB/s`);
    if (status.bitrate) parts.push(`the film needs ${(status.bitrate / 1048576).toFixed(1)} MB/s`);
    parts.push(status.seeders === 1 ? "1 seeder" : `${status.seeders} seeders`);
    return parts.join(" · ");
}

async function selectRelease(item, candidate) {
    if (selectingRelease.value || !candidate.decision.accepted || item.status !== "searching") return;
    selectingRelease.value = candidate.id;
    releaseErrors.value = { ...releaseErrors.value, [item.id]: "" };
    try {
        const selection = await api.selectMediaRelease(item.id, candidate.id);
        requests.value = requests.value.map(request => (request.id === item.id ? selection.request : request));
        jobs.value = [selection.job, ...jobs.value.filter(job => job.id !== selection.job.id)];
        message.value = `${item.title} is starting to download.`;
        scheduleActivityRefresh(500);
    } catch (caught) {
        releaseErrors.value = { ...releaseErrors.value, [item.id]: `Couldn’t select this release. ${caught.message}` };
    } finally {
        selectingRelease.value = "";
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

async function retryRequest(item) {
    retrying.value = item.id;
    error.value = "";
    try {
        const updated = await api.retryMediaRequest(item.id);
        requests.value = requests.value.map(candidate => (candidate.id === updated.id ? updated : candidate));
    } catch (caught) {
        error.value = `Couldn’t try ${item.title} again. ${caught.message}`;
    } finally {
        retrying.value = "";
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
    return catalog(submitted.value);
}

function canCancel(item) {
    return !["kodi_scanning", "seeding", "available", "failed", "cancelled"].includes(item.status);
}

function isActive(item) {
    return !["available", "failed", "cancelled"].includes(item.status);
}

/** The automatic picker is still to search or choose for this request. */
function pickingAutomatically(item) {
    return jobs.value.some(
        job =>
            job.aggregateId === item.id &&
            job.type === "auto_select_release" &&
            ["pending", "running"].includes(job.status),
    );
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

function selectedReleaseTitle(item) {
    if (!item.selectedReleaseId) return "";
    return releaseSearches.value[item.id]?.items?.find(value => value.id === item.selectedReleaseId)?.title ?? "";
}

// --- what a request is doing, in plain words --------------------------------
const REQUEST_STATES = {
    requested: "Requested",
    searching: "Choose a release",
    release_selected: "Starting",
    awaiting_vpn: "Waiting for VPN",
    fetching_metadata: "Starting",
    downloading: "Downloading",
    verifying: "Checking files",
    importing: "Adding to library",
    kodi_scanning: "Adding to library",
    seeding: "In library",
    available: "In library",
    failed: "Failed",
    cancelled: "Cancelled",
};

function requestStateLabel(item) {
    if (item.status === "searching" && !releaseSearches.value[item.id]) return "Requested";
    return REQUEST_STATES[item.status] ?? statusLabel(item.status);
}

function requestHint(item) {
    const download = requestDownload(item);
    switch (item.status) {
        case "requested":
        case "searching":
            if (item.scope.kind === "show") return "Request single seasons or episodes to download this show.";
            if (!vpnOpen.value) return "Set up or reconnect the VPN to look for releases.";
            if (pickingAutomatically(item)) return "Picking the release with the best balance of quality and seeders…";
            return releaseSearches.value[item.id] ? "" : "Press “Find releases” to see what can be downloaded.";
        case "release_selected":
        case "fetching_metadata":
            return "Connecting to other computers that share this release…";
        case "awaiting_vpn":
            return "Paused until the VPN is protecting downloads again. It continues by itself.";
        case "downloading":
            return download?.state === "paused_vpn" ? "Paused until the VPN is back. It continues by itself." : "";
        case "verifying":
            return "Making sure the downloaded files are complete.";
        case "importing":
        case "kodi_scanning":
            return "Almost there: the files are being added to your library.";
        case "seeding":
            return "Ready to watch. It keeps sharing for a while, as is polite.";
        default:
            return "";
    }
}

function requestProblem(item) {
    if (item.status === "cancelled" || item.status === "available") return "";
    const job = requestJob(item);
    return (
        requestDownload(item)?.error ||
        requestImport(item)?.error ||
        (job && job.status !== "succeeded" ? job.lastError : "") ||
        (item.status === "failed" ? requestKodiScan(item)?.lastError : "") ||
        item.error ||
        ""
    );
}

function showDownload(item) {
    return Boolean(requestDownload(item)) && ["fetching_metadata", "downloading", "verifying"].includes(item.status);
}

function downloadSummary(download) {
    if (!download.totalBytes) return "Getting file list…";
    const parts = [`${formatBytes(download.completedBytes)} of ${formatBytes(download.totalBytes)}`];
    if (download.state === "paused_vpn") parts.push("paused");
    else if (download.downloadRate > 0) {
        parts.push(formatRate(download.downloadRate));
        parts.push(formatRemaining((download.totalBytes - download.completedBytes) / download.downloadRate));
    } else parts.push(download.peers ? "waiting for data" : "looking for peers");
    if (download.peers) parts.push(`${download.peers} ${download.peers === 1 ? "peer" : "peers"}`);
    return parts.join(" · ");
}

function formatRemaining(seconds) {
    if (!Number.isFinite(seconds) || seconds <= 0) return "almost done";
    if (seconds < 60) return "less than a minute left";
    const minutes = Math.round(seconds / 60);
    if (minutes < 60) return `about ${minutes} min left`;
    const hours = Math.floor(minutes / 60);
    return `about ${hours} h ${minutes % 60} min left`;
}

function hasTechnicalDetails(item) {
    return Boolean(item.selectedReleaseId || requestDownload(item) || requestImport(item) || requestJob(item));
}

function qualityLabel(profile) {
    if (profile === "1080p-only") return "1080p upgrade";
    return { "1080p": "1080p", "4k": "4K", any: "Any quality" }[profile] ?? profile;
}

// --- release lists -----------------------------------------------------------
function showReleases(item) {
    return Boolean(releaseSearches.value[item.id]) && item.status === "searching" && !item.selectedReleaseId;
}

function releaseList(requestId) {
    return releaseLists.value[requestId] ?? { more: false, rejected: false };
}

function setReleaseList(requestId, change) {
    releaseLists.value = { ...releaseLists.value, [requestId]: { ...releaseList(requestId), ...change } };
}

function acceptedReleases(item) {
    return (releaseSearches.value[item.id]?.items ?? []).filter(candidate => candidate.decision.accepted);
}

function rejectedReleases(item) {
    return (releaseSearches.value[item.id]?.items ?? []).filter(candidate => !candidate.decision.accepted);
}

function hiddenAcceptedCount(item) {
    return releaseList(item.id).more ? 0 : Math.max(0, acceptedReleases(item).length - RELEASE_PREVIEW);
}

function releaseRows(item) {
    const list = releaseList(item.id);
    const accepted = acceptedReleases(item);
    return [
        ...(list.more ? accepted : accepted.slice(0, RELEASE_PREVIEW)),
        ...(list.rejected ? rejectedReleases(item) : []),
    ];
}

function releaseHeading(item) {
    const count = acceptedReleases(item).length;
    if (!count) return "No suitable release found";
    return count === 1 ? "1 release fits" : `${count} releases fit`;
}

function releaseSummary(item) {
    const search = releaseSearches.value[item.id];
    const answered = (search.indexers ?? []).filter(indexer => !indexer.error).length;
    const when = formatDateTime(search.createdAt);
    return `Best first · ${answered} of ${(search.indexers ?? []).length} sources answered${when ? ` · ${when}` : ""}`;
}

const SOURCE_NAMES = {
    "blu-ray": "Blu-ray",
    "web-dl": "WEB-DL",
    webrip: "WEBRip",
    hdtv: "HDTV",
    remux: "Remux",
    dvd: "DVD",
    cam: "Cam",
};
const CODEC_NAMES = { h265: "H.265", h264: "H.264", av1: "AV1" };

/** Resolution, source and codec of a release, from its parsed name. */
function releaseChips(candidate) {
    const parsed = candidate.parsed ?? {};
    const field = name => parsed[name] ?? parsed[name[0].toLowerCase() + name.slice(1)];
    const source = field("Source");
    const codec = field("VideoCodec");
    return [
        field("Resolution"),
        source && (SOURCE_NAMES[source] ?? source),
        codec && (CODEC_NAMES[codec] ?? codec),
        ...(field("DynamicRange") ?? []).map(value => String(value).toUpperCase()),
    ].filter(Boolean);
}

function rejectionReason(candidate) {
    if (candidate.decision.accepted) return "";
    return candidate.decision.reasons?.find(reason => reason.kind === "rejection")?.message ?? "";
}

/** Sources that were merely slower than the rest are a footnote, not an error. */
function wasSkippedAsSlow(indexer) {
    return /fast-result window|slower than the other sources/.test(indexer.error ?? "");
}

function indexerNote(searchResult) {
    const names = (searchResult.indexers ?? []).filter(wasSkippedAsSlow).map(indexer => indexer.indexerName);
    if (!names.length) return "";
    const list = names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : names[0];
    return `${list} ${names.length > 1 ? "were" : "was"} slower than the other sources and left out. “Search again” includes ${names.length > 1 ? "them" : "it"} if ${names.length > 1 ? "they answer" : "it answers"} in time.`;
}

function statusLabel(value) {
    return String(value ?? "").replaceAll("_", " ");
}

function canSearchReleases(item) {
    return ["requested", "searching"].includes(item.status) && item.scope.kind !== "show";
}

function failedIndexers(searchResult) {
    return (searchResult.indexers ?? []).filter(indexer => indexer.error && !wasSkippedAsSlow(indexer));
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
    (section, previous) => {
        if (previous && previous !== "activity") catalogPage(previous).draft = query.value;
        pendingCatalog?.abort();
        stopActivity();
        loading.value = false;
        closeDetails();
        query.value = "";
        results.value = [];
        error.value = "";
        message.value = "";
        if (section === "activity") return startActivity();
        const page = catalogPage(section);
        query.value = page.draft;
        submitted.value = page.term;
        if (Date.now() < page.expires) results.value = page.items;
        else void catalog(page.term);
    },
    { immediate: true },
);

watch(qualityProfile, value => writePreference("quality-profile", value));

onBeforeUnmount(() => {
    if (props.section !== "activity") catalogPage(props.section).draft = query.value;
    disposed = true;
    pendingCatalog?.abort();
    stopActivity();
    document.removeEventListener("visibilitychange", visibility);
    window.clearInterval(vpnTimer);
    document.body.classList.remove("request-dialog-open");
    document.removeEventListener("keydown", handleDialogKeydown);
});
</script>
