<template>
    <div class="app-shell">
        <header class="topbar">
            <ScreenControl
                v-if="playerInfo.screenAttached"
                :page="screenPage"
                :playing="!kodiRemote && Boolean(state.nowPlaying)"
                @notify="showToast"
            />
            <button class="brand" aria-label="Lichtsaal" @click="goToModeHome">
                <span class="brand-mark" :class="{ kodi: mode === 'kodi', requests: mode === 'requests' }"
                    ><UiIcon :name="mode === 'kodi' ? 'tv' : mode === 'requests' ? 'discover' : 'play'" /></span
                ><span>Lichtsaal</span>
            </button>
            <nav v-if="sectionTabs.length" class="section-tabs" aria-label="Sections">
                <button
                    v-for="tab in sectionTabs"
                    :key="tab.id"
                    :class="{ active: tab.active }"
                    :aria-current="tab.active ? 'page' : undefined"
                    @click="switchTab(tab.go)"
                >
                    {{ tab.label }}<i v-if="tab.badge">{{ tab.badge }}</i>
                </button>
            </nav>
            <strong v-else class="topbar-title">{{ view === "remote" ? "Remote" : "Settings" }}</strong>
            <div class="status-cluster">
                <span class="status-dot" :class="playerReady ? 'online' : ''" />
                <span>{{ playerLabel }}</span>
            </div>
            <button
                class="header-settings"
                :class="{ active: view === 'settings' }"
                :aria-label="view === 'settings' ? 'Close settings' : `Settings (${playerLabel})`"
                @click="toggleSettings"
            >
                <UiIcon :name="view === 'settings' ? 'close' : 'settings'" />
                <i class="status-dot" :class="playerReady ? 'online' : ''" />
            </button>
        </header>

        <div v-if="offline" class="offline-banner" role="status">
            <span class="offline-spinner" aria-hidden="true" />
            <span>Can’t reach Lichtsaal. Check that the app is open on your computer — reconnecting…</span>
        </div>

        <main>
            <section v-if="view === 'home'" class="page">
                <div class="page-heading">
                    <div>
                        <h1>{{ home.personalized ? "For you" : "Discover" }}</h1>
                    </div>
                    <div class="heading-actions">
                        <button
                            class="view-toggle"
                            :aria-label="richView ? 'Use compact video cards' : 'Use rich video cards'"
                            :aria-pressed="richView"
                            @click="toggleRichView"
                        >
                            <UiIcon :name="richView ? 'grid' : 'rows'" /><span>{{
                                richView ? "Compact" : "Rich view"
                            }}</span></button
                        ><button class="view-toggle" aria-label="Refresh" @click="loadHome">
                            <UiIcon name="refresh" /><span>Refresh</span>
                        </button>
                    </div>
                </div>
                <p v-if="!home.personalized && !loading" class="notice">
                    Connect a YouTube session for your personalized Home feed. Browsing and playback work without it.
                </p>
                <div v-if="homeError && !home.items.length" class="empty-state">
                    <UiIcon name="play" />
                    <h2>Couldn’t load videos</h2>
                    <p>{{ homeError }}</p>
                    <button class="button primary" @click="loadHome">Try again</button>
                </div>
                <MediaGrid
                    v-else
                    :items="home.items"
                    :loading="loading"
                    :rich="richView"
                    :status="videoStatus"
                    @play="play"
                    @queue="enqueue"
                    @next="enqueue($event, true)"
                    @share="shareVideo"
                    @download="downloadVideo"
                    @channel="openChannel"
                />
                <div v-if="home.nextPageToken" ref="homeSentinel" class="feed-sentinel">
                    <span v-if="loadingMore">Loading more recommendations…</span>
                    <button v-else class="button secondary" @click="loadMoreHome">Load more recommendations</button>
                </div>
            </section>

            <section v-else-if="view === 'search'" class="page">
                <div class="search-header">
                    <p class="eyebrow">Find something to watch</p>
                    <form class="searchbox search-dock" role="search" @submit.prevent="runSearch">
                        <SearchField
                            ref="searchInput"
                            v-model="query"
                            aria-label="Search YouTube"
                            youtube
                            placeholder="Search or paste a YouTube link"
                            @search="runSearch"
                        />
                        <button
                            class="button primary dock-action"
                            aria-label="Search YouTube"
                            :disabled="searching"
                            @mousedown.prevent
                        >
                            <UiIcon name="search" /><span>{{ searching ? "Searching…" : "Search" }}</span>
                        </button>
                    </form>
                </div>
                <button v-if="searchChannel" class="channel-result" @click="openChannel(searchChannel)">
                    <span>{{ searchChannel.channelName }}</span> Channel <UiIcon name="chevron-right" />
                </button>
                <div v-if="!searching && !searchResults.length && !searchChannel && !searchOffset" class="empty-state">
                    <UiIcon name="search" />
                    <template v-if="searchError"
                        ><h2>Couldn’t load results</h2>
                        <p>{{ searchError }}</p></template
                    >
                    <template v-else-if="searchedQuery">
                        <h2>No results for “{{ searchedQuery }}”</h2>
                        <p>Check the spelling or try fewer words.</p>
                    </template>
                    <template v-else>
                        <h2>Search YouTube</h2>
                        <p>Find videos and channels, then play them or add them to the queue.</p>
                    </template>
                </div>
                <MediaGrid
                    v-else
                    :items="searchResults"
                    :loading="searching"
                    :rich="richView"
                    :class="{ refreshing: searching && searchResults.length }"
                    :status="videoStatus"
                    @play="play"
                    @queue="enqueue"
                    @next="enqueue($event, true)"
                    @share="shareVideo"
                    @download="downloadVideo"
                    @channel="openChannel"
                />
                <div v-if="searchOffset" ref="pageSentinel" class="feed-sentinel">
                    <button class="button secondary" :disabled="paging" @click="moreVideos">
                        {{ paging ? "Loading…" : "More results" }}
                    </button>
                </div>
            </section>

            <section v-else-if="view === 'channel'" class="page">
                <button class="text-button back-link" @click="goBack(previousView)">
                    <UiIcon name="chevron-left" />Back
                </button>
                <div class="page-heading">
                    <div>
                        <p class="eyebrow">Channel</p>
                        <h1>{{ channel.title }}</h1>
                        <p class="muted clamp">{{ channel.description }}</p>
                    </div>
                </div>
                <div v-if="!channelLoading && !channel.items.length" class="empty-state">
                    <UiIcon name="play" />
                    <h2>No videos to show</h2>
                    <p>This channel has no public videos, or YouTube did not return any.</p>
                </div>
                <MediaGrid
                    v-else
                    :items="channel.items"
                    :loading="channelLoading"
                    :rich="richView"
                    :status="videoStatus"
                    @play="play"
                    @queue="enqueue"
                    @next="enqueue($event, true)"
                    @share="shareVideo"
                    @download="downloadVideo"
                    @channel="openChannel"
                />
                <div v-if="channel.nextOffset" ref="pageSentinel" class="feed-sentinel">
                    <button class="button secondary" :disabled="paging" @click="moreVideos">
                        {{ paging ? "Loading…" : "More videos" }}
                    </button>
                </div>
            </section>

            <section v-else-if="view === 'queue'" class="page watch-page">
                <div v-if="activeSource === 'kodi'" class="mode-handoff">
                    <UiIcon name="tv" /><span
                        ><strong>Playing from your library</strong
                        ><small>The remote has the controls for movies and shows.</small></span
                    ><button class="button secondary" @click="navigate('remote')">Open remote</button>
                </div>
                <div class="watch-layout" :class="{ solo: activeSource !== 'youtube' }">
                    <article v-if="state.nowPlaying" class="now-playing">
                        <img v-if="state.nowPlaying.thumbnail" :src="state.nowPlaying.thumbnail" alt="" />
                        <div class="now-info">
                            <h2>{{ state.nowPlaying.title }}</h2>
                            <button
                                v-if="activeSource === 'youtube' && state.nowPlaying.channelId"
                                class="channel-link"
                                @click="openChannel(state.nowPlaying)"
                            >
                                {{ state.nowPlaying.channelName }}
                            </button>
                            <p v-else>{{ state.nowPlaying.channelName }}</p>
                        </div>
                        <PlaybackScrubber
                            :key="state.nowPlaying?.identity ?? state.nowPlaying?.id"
                            :playback="state.playback"
                            :position="scrubberPosition"
                            :progress="progress"
                            :segments="segmentGradient"
                            @preview="previewScrub"
                            @commit="commitScrub"
                            @cancel="cancelScrub"
                        />
                        <div class="time-row">
                            <span>{{ formatTime(scrubberPosition) }}</span>
                            <ChoicePicker
                                v-if="chapters.length"
                                :key="state.nowPlaying.id"
                                class="chapter-picker"
                                label="Chapters"
                                reselect
                                :options="chapters"
                                :model-value="currentChapter"
                                @update:model-value="seconds => control({ action: 'seek', seconds })"
                            />
                            <span>{{ formatTime(state.playback.duration) }}</span>
                        </div>
                        <div class="transport">
                            <button
                                class="icon-button"
                                aria-label="Back ten seconds"
                                @click="control({ action: 'seekBy', seconds: -10 })"
                            >
                                <UiIcon name="replay" label="10" />
                            </button>
                            <button
                                class="play-button"
                                :class="{ busy: state.playback.buffering }"
                                :aria-label="state.playback.paused ? 'Play' : 'Pause'"
                                @click="control({ action: 'playpause' })"
                            >
                                <UiIcon :name="state.playback.paused ? 'play' : 'pause'" class="solid" />
                            </button>
                            <button
                                class="icon-button"
                                aria-label="Forward ten seconds"
                                @click="control({ action: 'seekBy', seconds: 10 })"
                            >
                                <UiIcon name="skip" label="10" />
                            </button>
                        </div>
                        <div class="volume-row">
                            <button :aria-label="volumePosition > 0 ? 'Mute' : 'Unmute'" @click="toggleMute">
                                <UiIcon :name="volumePosition > 0 ? 'volume' : 'mute'" /></button
                            ><input
                                v-model.number="volumePosition"
                                class="scrubber volume-slider"
                                type="range"
                                min="0"
                                max="100"
                                aria-label="Volume"
                                :style="{ '--progress': volumePosition + '%' }"
                                @input="updateVolume"
                                @change="finishVolume"
                            /><span>{{ Math.round(volumePosition) }}</span>
                        </div>
                        <p v-if="state.playback.error" class="error-text">{{ state.playback.error }}</p>
                    </article>
                    <div v-else class="empty-state now-empty">
                        <UiIcon name="tv" />
                        <h2>Nothing playing</h2>
                        <p>Choose a video from Home or Search.</p>
                    </div>

                    <div class="queue-block">
                        <div class="section-heading">
                            <h2>Up next</h2>
                            <span v-if="state.queue.length"
                                >{{ state.queue.length }}{{ queueDuration ? " · " + queueDuration : "" }}</span
                            >
                        </div>
                        <QueueList
                            v-if="state.queue.length"
                            :items="state.queue"
                            @play="play"
                            @move="move"
                            @remove="remove"
                            @drop-item="moveTo"
                        />
                        <p v-else class="queue-empty">Tap + next to any video to play it after this one.</p>
                    </div>

                    <aside v-if="activeSource === 'youtube'" class="recommendations-panel">
                        <div class="context-heading">
                            <h2>Recommended</h2>
                        </div>
                        <div v-if="contextLoading" class="context-loading"><span /><span /><span /></div>
                        <div v-else-if="watchContext.recommendations.length" class="recommendation-list">
                            <article
                                v-for="(item, index) in watchContext.recommendations.slice(0, 12)"
                                :key="item.id"
                                :data-tv-index="index"
                                data-tv-row="recommended"
                            >
                                <button class="recommendation-main" @click="play(item)">
                                    <span class="recommendation-art"
                                        ><img :src="item.thumbnail" alt="" loading="lazy" /><b v-if="item.duration">{{
                                            formatTime(item.duration)
                                        }}</b>
                                        <i
                                            v-if="videoStatus.progress[item.id]"
                                            class="mini-progress"
                                            :style="{ width: videoStatus.progress[item.id] + '%' }" /></span
                                    ><span
                                        ><strong>{{ item.title }}</strong
                                        ><small>{{ item.channelName }}</small></span
                                    >
                                </button>
                                <QueueButton
                                    class="recommendation-queue"
                                    :item="item"
                                    :status="videoStatus"
                                    @add="enqueue(item)"
                                />
                            </article>
                        </div>
                        <div v-else-if="contextError" class="context-empty">
                            <p>{{ contextError }}</p>
                            <button class="text-button" @click="loadWatchContext(true)">Try again</button>
                        </div>
                        <p v-else class="muted">No recommendations available.</p>
                    </aside>

                    <details
                        v-if="state.nowPlaying && activeSource === 'youtube'"
                        :key="state.nowPlaying.id"
                        class="comments-section"
                    >
                        <summary class="section-heading">
                            <h2>Comments</h2>
                            <UiIcon name="chevron-down" />
                        </summary>
                        <div v-if="contextLoading" class="comment-skeleton"><div v-for="i in 3" :key="i" /></div>
                        <div v-else-if="watchContext.comments.length" class="comment-list">
                            <article v-for="comment in watchContext.comments" :key="comment.id" class="comment-thread">
                                <img v-if="comment.avatar" :src="comment.avatar" alt="" loading="lazy" /><span
                                    v-else
                                    class="comment-avatar"
                                    >{{ comment.author.slice(0, 1).toUpperCase() }}</span
                                >
                                <div>
                                    <div class="comment-meta">
                                        <strong>{{ comment.author }}</strong
                                        ><small>{{ comment.publishedText }}</small>
                                    </div>
                                    <CommentText
                                        :text="comment.text"
                                        :duration="state.playback.duration"
                                        @seek="seconds => control({ action: 'seek', seconds })"
                                    />
                                    <div class="comment-stats">
                                        <span v-if="comment.likeCount">♡ {{ comment.likeCount }}</span
                                        ><button
                                            v-if="comment.replyCount || comment.repliesToken || comment.replies.length"
                                            class="reply-toggle"
                                            :disabled="comment.repliesLoading"
                                            @click="toggleReplies(comment)"
                                        >
                                            {{
                                                comment.repliesLoading
                                                    ? "Loading replies…"
                                                    : comment.expanded
                                                      ? "Hide replies"
                                                      : replyLabel(comment)
                                            }}
                                        </button>
                                    </div>
                                    <div v-if="comment.expanded" class="reply-list">
                                        <article v-for="reply in comment.replies" :key="reply.id">
                                            <img v-if="reply.avatar" :src="reply.avatar" alt="" loading="lazy" /><span
                                                v-else
                                                class="comment-avatar"
                                                >{{ reply.author.slice(0, 1).toUpperCase() }}</span
                                            >
                                            <div>
                                                <div class="comment-meta">
                                                    <strong>{{ reply.author }}</strong
                                                    ><small>{{ reply.publishedText }}</small>
                                                </div>
                                                <CommentText
                                                    :text="reply.text"
                                                    :duration="state.playback.duration"
                                                    @seek="seconds => control({ action: 'seek', seconds })"
                                                />
                                                <span v-if="reply.likeCount" class="reply-likes"
                                                    >♡ {{ reply.likeCount }}</span
                                                >
                                            </div>
                                        </article>
                                        <button
                                            v-if="comment.repliesToken"
                                            class="load-more-comments"
                                            :disabled="comment.repliesLoading"
                                            @click="loadReplies(comment)"
                                        >
                                            {{
                                                comment.repliesLoading
                                                    ? "Loading…"
                                                    : comment.replies.length
                                                      ? "Show more replies"
                                                      : "Show replies"
                                            }}
                                        </button>
                                        <p v-else-if="!comment.replies.length" class="muted">No replies available.</p>
                                    </div>
                                </div>
                            </article>
                            <button
                                v-if="watchContext.nextPageToken"
                                class="load-more-comments"
                                :disabled="commentsLoadingMore"
                                @click="loadMoreComments"
                            >
                                {{ commentsLoadingMore ? "Loading more comments…" : "Show more comments" }}
                            </button>
                        </div>
                        <div v-else class="context-empty">
                            <p>
                                {{
                                    watchContext.commentsDisabled
                                        ? "Comments are unavailable for this video."
                                        : contextError || "No comments yet."
                                }}
                            </p>
                            <button v-if="contextError" class="text-button" @click="loadWatchContext(true)">
                                Try again
                            </button>
                        </div>
                    </details>
                </div>
            </section>

            <section v-else-if="view === 'kodi-library'" class="page">
                <div class="page-heading library-heading">
                    <div>
                        <p class="eyebrow">Your library</p>
                        <h1>
                            {{ libraryType === "movies" ? "Movies" : "TV Shows" }}
                            <small>{{ filteredLibrary.length }}</small>
                        </h1>
                    </div>
                    <form class="library-tools search-dock" role="search" @submit.prevent="librarySearch.blur()">
                        <SearchField
                            ref="librarySearch"
                            v-model="libraryQuery"
                            :aria-label="`Search ${libraryType === 'movies' ? 'movies' : 'shows'}`"
                            :placeholder="`Search ${libraryType === 'movies' ? 'movies' : 'shows'}`"
                            @update:model-value="startResults"
                        />
                        <ChoicePicker
                            v-model="libraryFilter"
                            label="Filter by watched state"
                            :options="watchFilters"
                            @update:model-value="startResults"
                        />
                        <button
                            type="button"
                            class="button secondary dock-action"
                            aria-label="Refresh library"
                            @click="loadKodiLibrary(true)"
                        >
                            <UiIcon name="refresh" /><span>Refresh</span>
                        </button>
                    </form>
                </div>
                <div v-if="libraryLoading" class="poster-grid">
                    <div v-for="i in 12" :key="i" class="poster-card skeleton"><div class="poster-placeholder" /></div>
                </div>
                <div v-else-if="libraryError" class="empty-state">
                    <h2>Couldn’t load the library</h2>
                    <p>{{ libraryError }}</p>
                    <button class="button primary" @click="loadKodiLibrary(true)">Try again</button>
                </div>
                <div v-else-if="!filteredLibrary.length" class="empty-state">
                    <UiIcon :name="libraryType === 'movies' ? 'film' : 'tv'" />
                    <template v-if="libraryItems.length">
                        <h2>No matches</h2>
                        <p>Nothing fits this search and filter.</p>
                    </template>
                    <template v-else>
                        <h2>No {{ libraryType === "movies" ? "movies" : "shows" }} yet</h2>
                        <p>Request something and it appears here once it has downloaded.</p>
                        <button class="button primary" @click="setMode('requests')">Browse requests</button>
                    </template>
                </div>
                <LibraryGrid
                    v-else
                    ref="libraryGrid"
                    :items="filteredLibrary"
                    :show-shelves="!libraryQuery && libraryFilter === 'all'"
                    @open="openKodiItem"
                    @play="playKodiItem"
                />
            </section>

            <section v-else-if="view === 'kodi-detail'" class="detail-page">
                <button class="text-button back-link detail-back" @click="goBack('kodi-library')">
                    <UiIcon name="chevron-left" />{{ libraryType === "movies" ? "Movies" : "TV shows" }}
                </button>
                <div v-if="detailLoading" class="page"><p class="muted">Loading details…</p></div>
                <template v-else-if="selectedItem"
                    ><div
                        class="detail-hero"
                        :style="
                            selectedItem.fanart
                                ? {
                                      backgroundImage: `linear-gradient(to top, #0b0d10 2%, #0b0d1088 70%, #0b0d1044), url(${selectedItem.fanart})`,
                                  }
                                : {}
                        "
                    >
                        <div class="detail-content">
                            <img v-if="selectedItem.poster" :src="selectedItem.poster" alt="" />
                            <div>
                                <p class="eyebrow">{{ libraryType === "movies" ? "Movie" : "TV Show" }}</p>
                                <h1>{{ selectedItem.title }}</h1>
                                <p class="detail-meta">
                                    {{
                                        [
                                            selectedItem.year,
                                            selectedItem.runtime ? formatRuntime(selectedItem.runtime) : "",
                                            selectedItem.rating ? `★ ${Number(selectedItem.rating).toFixed(1)}` : "",
                                        ]
                                            .filter(Boolean)
                                            .join(" · ")
                                    }}
                                </p>
                                <p class="genre-list">{{ selectedItem.genre?.join(" · ") }}</p>
                                <p class="detail-plot">{{ selectedItem.plot || "No description available." }}</p>
                                <p v-if="selectedItem.offline" class="muted">
                                    Offline · Reconnect the drive and scan the library.
                                </p>
                                <div class="button-row detail-actions">
                                    <button
                                        v-if="libraryType === 'movies' && !selectedItem.offline"
                                        class="button primary"
                                        @click="playKodiItem(selectedItem, selectedItem.progress > 0)"
                                    >
                                        {{
                                            selectedItem.progress
                                                ? "Resume " + formatTime(selectedItem.resume?.position)
                                                : "Play"
                                        }}
                                    </button>
                                    <button
                                        v-if="
                                            libraryType === 'movies' && selectedItem.progress && !selectedItem.offline
                                        "
                                        class="button secondary"
                                        @click="playKodiItem(selectedItem, false)"
                                    >
                                        Start over
                                    </button>
                                    <button class="button secondary" @click="toggleWatched(selectedItem)">
                                        {{ selectedItem.watched ? "Mark unwatched" : "Mark watched" }}
                                    </button>
                                </div>
                            </div>
                        </div>
                    </div>
                    <div v-if="selectedItem.episodes" class="page episode-section">
                        <h2>Episodes</h2>
                        <div class="season-list">
                            <section v-for="season in groupedSeasons" :key="season.number" class="season-section">
                                <button
                                    class="season-header"
                                    :aria-expanded="expandedSeasons.has(season.number)"
                                    @click="toggleSeason(season.number)"
                                >
                                    <span
                                        ><strong>{{
                                            season.number === 0 ? "Specials" : `Season ${season.number}`
                                        }}</strong
                                        ><small
                                            >{{ season.watchedCount }} of {{ season.episodes.length }} watched</small
                                        ></span
                                    ><span class="season-progress"><i :style="{ width: season.progress + '%' }" /></span
                                    ><b>{{ expandedSeasons.has(season.number) ? "−" : "+" }}</b>
                                </button>
                                <div v-if="expandedSeasons.has(season.number)" class="episode-list">
                                    <article
                                        v-for="(episode, index) in season.episodes"
                                        :key="episode.id"
                                        :data-tv-index="index"
                                        data-tv-row="episodes"
                                        :data-tv-season="season.number"
                                    >
                                        <button
                                            class="episode-main"
                                            :disabled="episode.offline"
                                            @click="playKodiItem(episode, episode.progress > 0)"
                                        >
                                            <span class="episode-number">E{{ episode.episode }}</span
                                            ><span
                                                ><strong>{{ episode.title }}</strong
                                                ><small>{{
                                                    episode.progress
                                                        ? "Resume " + formatTime(episode.resume?.position)
                                                        : episode.runtime
                                                          ? formatRuntime(episode.runtime)
                                                          : ""
                                                }}</small></span
                                            ><span class="episode-play"><UiIcon name="play" class="solid" /></span>
                                        </button>
                                        <button
                                            v-if="episode.progress && !episode.offline"
                                            class="episode-restart"
                                            :aria-label="'Start over ' + episode.title"
                                            @click="playKodiItem(episode, false)"
                                        >
                                            Start over
                                        </button>
                                        <button
                                            class="watch-button"
                                            :aria-label="episode.watched ? 'Mark unwatched' : 'Mark watched'"
                                            @click="toggleWatched(episode)"
                                        >
                                            <UiIcon v-if="episode.watched" name="check" />
                                        </button>
                                    </article>
                                </div>
                            </section>
                        </div>
                    </div>
                </template>
            </section>

            <RequestBrowser
                v-else-if="view === 'request-browser'"
                ref="requestBrowser"
                :section="requestSection"
                :catalog-memory="catalogMemory"
                @open-activity="openRequests('activity')"
                @open-library="openLibrary"
                @open-settings="navigate('settings')"
            />

            <section v-else-if="view === 'remote'" class="remote" :class="{ native: !kodiRemote }">
                <img
                    v-if="state.nowPlaying && (state.nowPlaying.poster || state.nowPlaying.thumbnail)"
                    class="remote-backdrop"
                    :src="state.nowPlaying.poster || state.nowPlaying.thumbnail"
                    alt=""
                />
                <div class="remote-now" :class="{ poster: activeSource === 'kodi', idle: !state.nowPlaying }">
                    <template v-if="state.nowPlaying">
                        <img
                            v-if="state.nowPlaying.poster || state.nowPlaying.thumbnail"
                            class="remote-art"
                            :src="state.nowPlaying.poster || state.nowPlaying.thumbnail"
                            alt=""
                        />
                        <span v-else class="remote-art remote-art-empty"><UiIcon name="film" /></span>
                        <div class="remote-meta">
                            <p class="eyebrow">{{ nowPlayingKicker }}</p>
                            <h2>{{ state.nowPlaying.title }}</h2>
                            <p>{{ state.nowPlaying.channelName }}</p>
                        </div>
                        <button
                            v-if="activeSource === 'youtube'"
                            class="remote-open"
                            aria-label="Open queue and recommendations"
                            @click="openNowPlaying"
                        >
                            <UiIcon name="queue" />
                        </button>
                        <div class="remote-scrub">
                            <span>{{ formatTime(scrubberPosition) }}</span
                            ><PlaybackScrubber
                                :key="state.nowPlaying?.identity ?? state.nowPlaying?.id"
                                :playback="state.playback"
                                :position="scrubberPosition"
                                :progress="progress"
                                :segments="segmentGradient"
                                @preview="previewScrub"
                                @commit="commitScrub"
                                @cancel="cancelScrub"
                            /><span>{{ formatTime(state.playback.duration) }}</span>
                        </div>
                    </template>
                    <template v-else>
                        <span class="remote-idle-icon"><UiIcon name="tv" /></span>
                        <div class="remote-meta">
                            <h2>Nothing playing</h2>
                            <p>Pick something from YouTube or your library.</p>
                        </div>
                    </template>
                </div>

                <div v-if="kodiRemote" class="remote-pad">
                    <button class="pad-corner tl" @click="tap('info')">
                        <UiIcon name="info" /><small>Info</small>
                    </button>
                    <button class="pad-corner tr" @click="tap('context')">
                        <UiIcon name="menu" /><small>Menu</small>
                    </button>
                    <button class="pad-corner bl" @click="tap('back')">
                        <UiIcon name="back" /><small>Back</small>
                    </button>
                    <button class="pad-corner br" @click="tap('home')">
                        <UiIcon name="home" /><small>Home</small>
                    </button>
                    <div
                        class="dpad"
                        role="group"
                        aria-label="Navigation pad. Press, hold or swipe."
                        @pointerdown="padDown"
                        @pointermove="padMove"
                        @pointerup="padUp"
                        @pointercancel="padUp"
                        @pointerleave="padUp"
                        @click.capture="padClick"
                        @contextmenu.prevent
                    >
                        <button
                            v-for="direction in padDirections"
                            :key="direction.id"
                            class="dpad-dir"
                            :class="direction.id"
                            :aria-label="direction.label"
                            :data-direction="direction.id"
                            @click="tap(direction.id)"
                        >
                            <UiIcon :name="direction.icon" :label="direction.text" />
                        </button>
                        <button class="dpad-ok" aria-label="Select" @click="tap('select')">OK</button>
                    </div>
                </div>

                <p v-if="state.playback.error" class="error-text">{{ state.playback.error }}</p>
                <div class="transport">
                    <button
                        class="icon-button"
                        :disabled="!kodiRemote && (!state.nowPlaying || state.nowPlaying.mediaType === 'movie')"
                        aria-label="Previous"
                        @click="remote('previous')"
                    >
                        <UiIcon name="previous" /></button
                    ><button
                        class="icon-button"
                        :disabled="!kodiRemote && !state.nowPlaying"
                        aria-label="Back ten seconds"
                        @click="control({ action: 'seekBy', seconds: -10 })"
                    >
                        <UiIcon name="replay" label="10" /></button
                    ><button
                        class="play-button"
                        :disabled="!kodiRemote && !state.nowPlaying"
                        :class="{ busy: state.playback.buffering }"
                        :aria-label="state.playback.paused ? 'Play' : 'Pause'"
                        @click="control({ action: 'playpause' })"
                    >
                        <UiIcon :name="state.playback.paused ? 'play' : 'pause'" class="solid" /></button
                    ><button
                        class="icon-button"
                        :disabled="!kodiRemote && !state.nowPlaying"
                        aria-label="Forward ten seconds"
                        @click="control({ action: 'seekBy', seconds: 10 })"
                    >
                        <UiIcon name="skip" label="10" /></button
                    ><button
                        class="icon-button"
                        :disabled="
                            !kodiRemote &&
                            (!state.nowPlaying ||
                                state.nowPlaying.mediaType === 'movie' ||
                                (activeSource === 'youtube' && !state.queue.length))
                        "
                        aria-label="Next"
                        @click="remote('next')"
                    >
                        <UiIcon name="next" />
                    </button>
                </div>

                <PlayerOptions
                    v-if="state.nowPlaying && (!kodiRemote || activeSource !== 'youtube')"
                    :kodi="kodiRemote"
                    :remember="identity.admin && !!state.nowPlaying.seriesId && !!state.nowPlaying.identity"
                    :identity="state.nowPlaying.identity"
                    :revision="state.playback.optionsRevision"
                    :media-key="state.nowPlaying.identity || String(state.nowPlaying.id)"
                    :loading="!!state.playback.buffering"
                />
                <div class="remote-extras" :class="{ pair: !kodiRemote }">
                    <template v-if="kodiRemote">
                        <button @click="openTextSheet"><UiIcon name="keyboard" />Keyboard</button
                        ><button @click="tap('osd')"><UiIcon name="osd" />Controls</button>
                    </template>
                    <button v-else-if="activeSource === 'youtube'" @click="openNowPlaying">
                        <UiIcon name="queue" />Queue
                    </button>
                    <button v-else @click="setMode('kodi')"><UiIcon name="library" />Library</button>
                    <button :disabled="!state.nowPlaying" @click="remote('stop')"><UiIcon name="stop" />Stop</button>
                </div>

                <div class="volume-row">
                    <button :aria-label="volumePosition > 0 ? 'Mute' : 'Unmute'" @click="toggleMute">
                        <UiIcon :name="volumePosition > 0 ? 'volume' : 'mute'" /></button
                    ><input
                        v-model.number="volumePosition"
                        class="scrubber volume-slider"
                        type="range"
                        min="0"
                        max="100"
                        aria-label="Volume"
                        :style="{ '--progress': volumePosition + '%' }"
                        @input="updateVolume"
                        @change="finishVolume"
                    /><span>{{ Math.round(volumePosition) }}</span>
                </div>
            </section>

            <section v-else-if="view === 'settings'" class="page narrow-page">
                <PairDevice v-if="!identity.admin" admin />
                <SettingsView
                    v-else
                    :status="status"
                    :player-info="playerInfo"
                    :player-label="playerLabel"
                    :player-ready="playerReady"
                    :offline="offline"
                    :kodi-remote="kodiRemote"
                    :player-error="playerError"
                    :focus-vpn="settingsReturn === 'request-browser'"
                    @choose-player="choosePlayer"
                    @scanned="invalidate"
                    @notify="showToast"
                    @refresh="refreshStatus"
                    @reload-home="loadHome"
                />
                <p class="muted remote-address">Remote address · {{ remoteAddress }}</p>
            </section>
        </main>

        <div v-if="showMiniPlayer" class="mini-player">
            <button class="mini-main" aria-label="Open now playing" @click="openNowPlaying">
                <img
                    v-if="state.nowPlaying.poster || state.nowPlaying.thumbnail"
                    :src="state.nowPlaying.poster || state.nowPlaying.thumbnail"
                    alt=""
                /><span
                    ><strong>{{ state.playback.buffering ? "Loading… " : "" }}{{ state.nowPlaying.title }}</strong
                    ><small>{{ state.nowPlaying.channelName || nowPlayingKicker }}</small></span
                >
            </button>
            <button
                v-if="state.playback.buffering"
                class="mini-toggle"
                aria-label="Cancel loading"
                @click="remote('stop')"
            >
                <UiIcon name="stop" />
            </button>
            <button
                v-else
                class="mini-toggle"
                :aria-label="state.playback.paused ? 'Play' : 'Pause'"
                @click="control({ action: 'playpause' })"
            >
                <UiIcon :name="state.playback.paused ? 'play' : 'pause'" class="solid" />
            </button>
            <i class="mini-progress" :style="{ width: progress + '%' }" />
        </div>

        <aside v-if="credits" class="up-next credit-controls" aria-label="Credits">
            <template v-if="creditNext">
                <img v-if="creditNext.art" :src="creditNext.art" alt="" />
                <div class="next-copy">
                    <strong>{{ creditNext.title }}</strong>
                    <small>{{ creditNext.meta }}</small>
                </div>
                <button
                    v-if="upNext"
                    class="text-button"
                    @click="control({ action: 'cancelNextEpisode', token: creditNext.token })"
                >
                    Cancel · {{ upNext.seconds }}s
                </button>
            </template>
            <div class="next-actions" :class="{ single: !creditNext }">
                <button class="button secondary" @click="control(playbackCue.command)">
                    Watch credits full screen
                </button>
                <button
                    v-if="creditNext"
                    class="button primary"
                    @click="control({ action: 'playNextEpisode', token: creditNext.token })"
                >
                    Next episode
                </button>
            </div>
        </aside>
        <button
            v-else-if="playbackCue && !upNext"
            class="button primary playback-cue"
            @click="control(playbackCue.command)"
        >
            {{ playbackCue.label }}
        </button>
        <aside v-else-if="upNext" class="up-next" aria-label="Next episode">
            <img v-if="upNext.art" :src="upNext.art" alt="" />
            <div class="next-copy">
                <strong>{{ upNext.title }}</strong
                ><small>{{ upNext.meta }}</small>
            </div>
            <div class="next-actions">
                <button class="button secondary" @click="control({ action: 'cancelNextEpisode', token: upNext.token })">
                    Cancel
                </button>
                <button class="button primary" @click="control({ action: 'playNextEpisode', token: upNext.token })">
                    Play now · {{ upNext.seconds }}s
                </button>
            </div>
        </aside>
        <div class="toast-region" role="status" aria-live="polite">
            <Transition name="toast">
                <div v-if="toast" class="toast" :class="toast.error ? 'toast-error' : ''">
                    {{ toast.message
                    }}<button
                        v-if="toast.action"
                        @click="
                            toast.action.run();
                            toast = null;
                        "
                    >
                        {{ toast.action.label }}
                    </button>
                </div>
            </Transition>
        </div>

        <div v-if="textSheet" class="sheet-backdrop" @click.self="textSheet = false">
            <form
                class="sheet"
                role="dialog"
                aria-modal="true"
                aria-labelledby="text-sheet-title"
                @submit.prevent="submitText"
            >
                <h2 id="text-sheet-title">Send text to the player</h2>
                <p class="muted">Fills the text field that is open on the TV, such as a search box.</p>
                <input
                    ref="textInput"
                    v-model="textValue"
                    aria-label="Text to send"
                    placeholder="Type here"
                    autocomplete="off"
                    enterkeyhint="send"
                />
                <div class="button-row">
                    <button type="button" class="button secondary" @click="textSheet = false">Cancel</button
                    ><button class="button primary" :disabled="!textValue.trim()">Send</button>
                </div>
            </form>
        </div>

        <nav class="bottom-nav" aria-label="Main navigation">
            <button
                v-for="tab in mainTabs"
                :key="tab.id"
                :class="{ active: mainTab === tab.id }"
                :aria-current="mainTab === tab.id ? 'page' : undefined"
                :aria-description="mainTab === tab.id ? repeatHint : undefined"
                :title="mainTab === tab.id ? repeatHint : undefined"
                @click="selectMainTab(tab.id)"
            >
                <span><UiIcon :name="tab.icon" /></span>{{ tab.label }}
                <span v-if="mainTab === tab.id && sectionTabs.length" class="section-dots" aria-hidden="true">
                    <b v-for="section in sectionTabs" :key="section.id" :class="{ current: section.active }" />
                </span>
            </button>
        </nav>
    </div>
</template>

<script setup>
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import PlaybackScrubber from "./components/PlaybackScrubber.vue";
import ChoicePicker from "./components/ChoicePicker.vue";
import SearchField from "./components/SearchField.vue";
import ScreenControl from "./components/ScreenControl.vue";
import { browse, card, details } from "./screen.js";
import UiIcon from "./components/UiIcon.js";
import MediaGrid from "./components/MediaGrid.js";
import CommentText from "./components/CommentText.vue";
import QueueButton from "./components/QueueButton.vue";
import QueueList from "./components/QueueList.vue";
import LibraryGrid from "./components/LibraryGrid.vue";
import PlayerOptions from "./components/PlayerOptions.vue";
import PairDevice from "./components/PairDevice.vue";
import { identity } from "./stores/pairing.ts";
import { usePlayback } from "./stores/playback.ts";
import { useQueue } from "./stores/queue.ts";
import { useConnection } from "./stores/connection.ts";
import { useLibrary } from "./stores/library.ts";
import { parseRoute, useHistory } from "./router.ts";
import { formatTime, formatRuntime } from "./format.js";
import { readPreference, writePreference } from "./preferences.js";
import { api } from "./api.js";
import { createNowPlayingSession } from "./nowPlayingSession.js";
import RequestBrowser from "./components/RequestBrowser.vue";
import SettingsView from "./components/SettingsView.vue";
const remoteAddress = location.origin;
const view = ref("home");
const previousView = ref("home");
import { youtubeLink, looksLikeLink, rememberQuery } from "./youtube.js";
const query = ref("");
const searchChannel = ref(null),
    searchOffset = ref(null),
    paging = ref(false),
    searchError = ref("");
const searchInput = ref(null);
const librarySearch = ref(null);
const watchFilters = [
    { value: "all", label: "All" },
    { value: "unwatched", label: "Unwatched" },
    { value: "watched", label: "Watched" },
];
function startResults() {
    window.scrollTo({ top: 0, behavior: "instant" });
}
const mode = ref(readPreference("mode") || "youtube");
const richView = ref(readPreference("youtube-view") === "rich");
const requestSection = ref("movies");
const catalogMemory = new Map();
const {
    libraryType,
    libraryItems,
    libraryQuery,
    libraryFilter,
    libraryLoading,
    libraryError,
    filteredLibrary,
    loadKodiLibrary,
    invalidate,
} = useLibrary();
const selectedItem = ref(null);
const detailLoading = ref(false);
const expandedSeasons = ref(new Set());
const settingsReturn = ref("home");
const lastYoutubeView = ref("home");
const textSheet = ref(false);
const textValue = ref("");
const textInput = ref(null);
const volumeBeforeMute = ref(50);
const loading = ref(true);
const loadingMore = ref(false);
const searching = ref(false);
const home = ref({ personalized: false, items: [], nextPageToken: null });
const homeSentinel = ref(null);
const pageSentinel = ref(null);
const searchResults = ref([]);
const searchedQuery = ref("");
const homeError = ref("");
const homeLoaded = ref(false);
const channel = ref({ items: [] });
const channelId = ref("");
const channelLoading = ref(false);
const detailId = ref("");
const status = ref(null);
const offline = useConnection(applyState, refreshStatus);
const { state, progress, activeSource, scrubberPosition, scrubbing, volumePosition, adjustingVolume, merge } =
    usePlayback();
const playbackCue = computed(() => {
    if (offline.value || !state.value.nowPlaying) return null;
    const { intro, currentTime, creditsToken } = state.value.playback;
    if (intro && currentTime >= intro.start && currentTime < intro.end) {
        return { label: "Skip intro", command: { action: "seek", seconds: intro.end, startToken: intro.token } };
    }
    if (creditsToken != null) {
        return { label: "Watch credits full screen", command: { action: "watchCredits", token: creditsToken } };
    }
    return null;
});
const upNext = computed(() => {
    const next = state.value.playback.nextEpisode;
    return offline.value || (state.value.nowPlaying && !next?.duringCredits) ? null : next;
});
const credits = computed(() => playbackCue.value?.command.action === "watchCredits");
const creditNext = computed(() => {
    const offer = upNext.value ?? state.value.playback.creditNext;
    return credits.value && offer?.token === state.value.playback.creditsToken ? offer : null;
});
const { enqueue, remove, move, moveTo } = useQueue(applyState, showToast);
const playerInfo = ref({ player: "builtin", builtinAvailable: true, screenAttached: false });
const playerError = ref("");
const kodiRemote = computed(() => playerInfo.value.player === "kodi");
const playerReady = computed(
    () =>
        !offline.value && Boolean(status.value?.kodiConnected) && (kodiRemote.value || playerInfo.value.screenAttached),
);
const playerLabel = computed(() => {
    if (offline.value) return "Disconnected";
    if (!status.value) return "Connecting…";
    if (playerReady.value) return "Player ready";
    return kodiRemote.value ? "Kodi offline" : "App not open";
});
const padDirections = ["up", "right", "down", "left"].map(id => ({
    id,
    icon: `chevron-${id}`,
    label: id[0].toUpperCase() + id.slice(1),
    text: "",
}));
function updatePlayer(result) {
    if (result.player !== playerInfo.value.player) {
        invalidate();
        catalogMemory.clear();
        detailsGeneration++;
        if (view.value === "kodi-library") void loadKodiLibrary();
        else if (view.value === "kodi-detail") void openKodiItem({ id: detailId.value });
    }
    playerInfo.value = result;
}
async function choosePlayer(player) {
    playerError.value = "";
    try {
        intent++;
        statusGeneration++;
        playerInfo.value = await api.setPlayer(player);
        invalidate();
        catalogMemory.clear();
        selectedItem.value = null;
        settingsReturn.value = "remote";
        await refreshStatus();
    } catch (error) {
        playerError.value = error.message;
    }
}
const toast = ref(null);
const watchContext = ref({ source: "", recommendations: [], comments: [], commentsDisabled: false });
const contextLoading = ref(false);
const contextError = ref("");
const commentsLoadingMore = ref(false);
let contextRequest = 0;
let toastTimer;
let intent = 0,
    navigation = 0,
    searchGeneration = 0,
    detailsGeneration = 0;
let homeGeneration = 0,
    statusGeneration = 0,
    liveRevision = 0;
let nowPlayingSession;
let homeObserver;
let pageObserver;
let pendingVolume = null;
let volumeRequest = null;
let volumeInteraction = 0;
const mainTabs = [
    { id: "youtube", icon: "play", label: "YouTube" },
    { id: "kodi", icon: "library", label: "Library" },
    { id: "requests", icon: "download", label: "Requests" },
    { id: "remote", icon: "remote", label: "Remote" },
];
const mainTab = computed(() => (view.value === "remote" ? "remote" : view.value === "settings" ? "" : mode.value));
const sectionTabs = computed(() => {
    if (view.value === "remote" || view.value === "settings") return [];
    if (mode.value === "kodi")
        return [
            { id: "movies", label: "Movies", active: libraryType.value === "movies", go: () => openLibrary("movies") },
            {
                id: "tvshows",
                label: "TV Shows",
                active: libraryType.value === "tvshows",
                go: () => openLibrary("tvshows"),
            },
        ];
    if (mode.value === "requests")
        return [
            { id: "movies", label: "Movies" },
            { id: "tvshows", label: "TV Shows" },
            { id: "activity", label: "Activity" },
        ].map(tab => ({ ...tab, active: requestSection.value === tab.id, go: () => openRequests(tab.id) }));
    return [
        { id: "home", label: "Home", active: view.value === "home" || view.value === "channel" },
        { id: "search", label: "Search", active: view.value === "search" },
        { id: "queue", label: "Queue", active: view.value === "queue", badge: state.value.queue.length },
    ].map(tab => ({ ...tab, go: () => navigate(tab.id) }));
});
const requestBrowser = ref(null),
    libraryGrid = ref(null);
function screenPage(anchor) {
    const { index, row } = anchor;
    const section = sectionTabs.value.find(t => t.active)?.label;
    switch (view.value) {
        case "kodi-library": {
            const shelf = libraryGrid.value?.shelves.find(s => s.title === row);
            if (shelf)
                return browse("Library · " + shelf.title, shelf.entries, index, true, ({ item, episode }) =>
                    card(
                        { ...item, poster: item.fanart || item.poster },
                        episode ? `S${episode.season} E${episode.episode} · ${episode.title}` : "",
                    ),
                );
            return browse("Library · " + section, filteredLibrary.value, index);
        }
        case "kodi-detail": {
            const season =
                groupedSeasons.value.find(s => s.number === anchor.season && expandedSeasons.value.has(s.number)) ||
                groupedSeasons.value.find(s => expandedSeasons.value.has(s.number));
            return details(
                "Library · " + section + (season ? " · Season " + season.number : ""),
                detailLoading.value ? null : selectedItem.value,
                season?.episodes || [],
                anchor,
            );
        }
        case "request-browser":
            return requestBrowser.value?.screenPage(anchor) || { section: "Requests" };
        case "home":
            return browse("YouTube · Home", home.value.items, index, true);
        case "search":
            return browse("YouTube · Search", searchResults.value, index, true);
        case "channel":
            return browse("YouTube · " + (channel.value.title || "Channel"), channel.value.items, index, true);
        case "queue":
            return row === "recommended"
                ? browse("YouTube · Recommended", watchContext.value.recommendations, index, true)
                : browse("YouTube · Queue", state.value.queue, index, true);
        case "remote":
            return state.value.nowPlaying
                ? browse("Now playing", [state.value.nowPlaying], 0, activeSource.value === "youtube")
                : { section: "Choose a title on your phone" };
        default:
            return { section: "Browsing paused" };
    }
}
const showMiniPlayer = computed(() => Boolean(state.value.nowPlaying) && !["queue", "remote"].includes(view.value));
const nowPlayingKicker = computed(() => {
    if (activeSource.value !== "kodi") return "YouTube";
    return state.value.nowPlaying?.mediaType === "episode" ? "Episode" : "Movie";
});
const segmentGradient = computed(() => {
    const duration = Number(state.value.playback.duration) || 0;
    if (!duration || !state.value.sponsorSegments?.length) return "linear-gradient(transparent, transparent)";
    const stops = state.value.sponsorSegments.flatMap(segment => {
        const start = Math.max(0, Math.min(100, (Number(segment.segment?.[0]) / duration) * 100));
        const end = Math.max(start, Math.min(100, (Number(segment.segment?.[1]) / duration) * 100));
        return [`transparent ${start}%`, `#e7a93b ${start}%`, `#e7a93b ${end}%`, `transparent ${end}%`];
    });
    return `linear-gradient(to right, ${stops.join(", ")})`;
});
const groupedSeasons = computed(() => {
    const groups = new Map();
    for (const episode of selectedItem.value?.episodes || []) {
        const number = Number(episode.season) || 0;
        if (!groups.has(number)) groups.set(number, []);
        groups.get(number).push(episode);
    }
    return [...groups.entries()]
        .sort(([a], [b]) => a - b)
        .map(([number, episodes]) => {
            const watchedCount = episodes.filter(episode => episode.watched).length;
            return {
                number,
                episodes,
                watchedCount,
                progress: episodes.length ? (watchedCount / episodes.length) * 100 : 0,
            };
        });
});

function toggleRichView() {
    richView.value = !richView.value;
    writePreference("youtube-view", richView.value ? "rich" : "compact");
}
const chapters = computed(() =>
    (state.value.nowPlaying?.chapters ?? []).map(({ title, start }) => ({
        label: formatTime(start) + " · " + title,
        shortLabel: title,
        value: start,
    })),
);
const currentChapter = computed(
    () =>
        chapters.value.findLast(chapter => chapter.value <= scrubberPosition.value)?.value ?? chapters.value[0]?.value,
);
const videoStatus = computed(() => ({
    queued: new Set(state.value.queue.map(item => item.id)),
    playing: activeSource.value === "youtube" ? state.value.nowPlaying.id : null,
    next: state.value.queue[0]?.id,
    progress: Object.fromEntries(
        Object.entries(state.value.youtubeProgress ?? {}).map(([id, [position, duration]]) => [
            id,
            Math.min(100, (position / duration) * 100),
        ]),
    ),
}));
const queueDuration = computed(() => {
    const queue = state.value.queue;
    if (!queue.length || queue.some(item => !(item.duration > 0))) return "";
    const seconds = queue.reduce(
        (n, item) =>
            n + Math.max(0, item.duration - (item.startSeconds ?? state.value.youtubeProgress?.[item.id]?.[0] ?? 0)),
        0,
    );
    return seconds < 60 ? formatTime(seconds) : formatRuntime(seconds);
});
async function shareVideo(item) {
    const url = "https://youtu.be/" + item.id + (item.startSeconds != null ? "?t=" + item.startSeconds : "");
    try {
        if (navigator.share) await navigator.share({ title: item.title, url });
        else if (navigator.clipboard) {
            await navigator.clipboard.writeText(url);
            showToast("Link copied");
        } else window.prompt("Copy video link", url);
    } catch (error) {
        if (error.name !== "AbortError") window.prompt("Copy video link", url);
    }
}
function downloadVideo(item) {
    showToast(`Preparing “${item.title}” for download`);
    const link = document.createElement("a");
    link.href = api.downloadUrl(item);
    link.download = "";
    document.body.appendChild(link);
    link.click();
    link.remove();
}
function showToast(message, error = false, action) {
    toast.value = { message, error, action };
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast.value = null), action ? 6000 : 3200);
}
let lastStart;
function applyState(value) {
    if (value.playerInfo) updatePlayer(value.playerInfo);
    liveRevision++;
    merge(value);
    const item = state.value.nowPlaying;
    if (
        item?.startedFrom &&
        !state.value.playback.buffering &&
        !state.value.playback.error &&
        item.startToken !== lastStart
    ) {
        const token = item.startToken;
        lastStart = token;
        if (Math.abs(state.value.playback.currentTime - item.startedFrom) < 3) {
            showToast("Playing from " + formatTime(item.startedFrom), false, {
                label: "Start over",
                run: () => {
                    if (state.value.nowPlaying?.startToken === token)
                        return control({ action: "seek", seconds: 0, startToken: token });
                },
            });
        }
    }
    nowPlayingSession?.sync();
}
async function refreshStatus() {
    const generation = ++statusGeneration,
        revision = liveRevision;
    const snapshot = await api.status();
    if (generation !== statusGeneration) return;
    status.value = snapshot;
    offline.value = false;
    if (revision === liveRevision) applyState(snapshot);
    if (!snapshot.playerInfo && generation === statusGeneration) {
        const info = await api.playerInfo();
        if (generation === statusGeneration) updatePlayer(info);
    }
}
async function loadHome() {
    const generation = ++homeGeneration;
    loading.value = true;
    homeLoaded.value = true;
    homeError.value = "";
    try {
        const page = await api.home();
        if (generation === homeGeneration) home.value = page;
    } catch (error) {
        if (generation !== homeGeneration) return;
        homeError.value = error.message;
        if (home.value.items.length) showToast(error.message, true);
    } finally {
        if (generation === homeGeneration) loading.value = false;
    }
}
async function loadMoreHome() {
    if (view.value !== "home" || loading.value || loadingMore.value || !home.value.nextPageToken) return;
    const generation = homeGeneration;
    let pageLoaded = false;
    loadingMore.value = true;
    try {
        const page = await api.home(home.value.nextPageToken);
        if (generation !== homeGeneration) return;
        const knownIds = new Set(home.value.items.map(item => item.id));
        home.value = {
            ...home.value,
            nextPageToken: page.nextPageToken,
            items: [...home.value.items, ...page.items.filter(item => !knownIds.has(item.id))],
        };
        pageLoaded = true;
    } catch (error) {
        showToast(error.message, true);
    } finally {
        loadingMore.value = false;
        if (pageLoaded) {
            await nextTick();
            observeHomeSentinel(homeSentinel.value);
        }
    }
}
async function loadWatchContext(force = false) {
    if (activeSource.value !== "youtube") {
        contextRequest++;
        contextLoading.value = false;
        watchContext.value = { recommendations: [], comments: [] };
        return;
    }
    const videoId = state.value.nowPlaying?.id;
    if (!videoId || (!force && watchContext.value.videoId === videoId)) return;
    const requestId = ++contextRequest;
    contextLoading.value = true;
    contextError.value = "";
    watchContext.value = { videoId, source: "", recommendations: [], comments: [], commentsDisabled: false };
    try {
        const result = await api.watchContext(videoId);
        if (requestId === contextRequest)
            watchContext.value = {
                videoId,
                ...result,
                recommendations: result.recommendations ?? [],
                comments: (result.comments ?? []).map(prepareComment),
            };
    } catch (error) {
        if (requestId === contextRequest) contextError.value = error.message;
    } finally {
        if (requestId === contextRequest) contextLoading.value = false;
    }
}
function replyLabel(comment) {
    const count = comment.replyCount || comment.replies.length;
    return count ? count + (count === 1 ? " reply" : " replies") : "Show replies";
}
function prepareComment(comment) {
    return {
        ...comment,
        expanded: false,
        repliesLoading: false,
        replies: (comment.replies ?? []).map(reply => ({ ...reply })),
    };
}
async function loadMoreComments() {
    const token = watchContext.value.nextPageToken;
    const videoId = state.value.nowPlaying?.id;
    if (!token || !videoId || commentsLoadingMore.value) return;
    commentsLoadingMore.value = true;
    try {
        const page = await api.watchContextContinuation(videoId, token);
        if (state.value.nowPlaying?.id !== videoId || watchContext.value.nextPageToken !== token) return;
        const known = new Set(watchContext.value.comments.map(comment => comment.id));
        watchContext.value.comments.push(
            ...(page.comments ?? []).filter(comment => !known.has(comment.id)).map(prepareComment),
        );
        watchContext.value.nextPageToken = page.nextPageToken ?? null;
    } catch (error) {
        showToast(error.message, true);
    } finally {
        commentsLoadingMore.value = false;
    }
}
async function toggleReplies(comment) {
    comment.expanded = !comment.expanded;
    if (comment.expanded && !comment.replies.length && comment.repliesToken) await loadReplies(comment);
}
async function loadReplies(comment) {
    const videoId = state.value.nowPlaying?.id;
    if (!videoId || !comment.repliesToken || comment.repliesLoading) return;
    comment.repliesLoading = true;
    try {
        const page = await api.watchContextContinuation(videoId, comment.repliesToken, true);
        const known = new Set(comment.replies.map(reply => reply.id));
        comment.replies.push(...(page.comments ?? []).filter(reply => !known.has(reply.id)));
        comment.repliesToken = page.nextPageToken ?? null;
    } catch (error) {
        showToast(error.message, true);
    } finally {
        comment.repliesLoading = false;
    }
}
watch(query, value => {
    if (value.trim()) return;
    searchGeneration++;
    searching.value = false;
    searchResults.value = [];
    searchedQuery.value = "";
    searchChannel.value = null;
    searchOffset.value = null;
    searchError.value = "";
});
async function runSearch() {
    searchInput.value?.blur();
    const term = query.value.trim();
    if (!term) return;
    const link = youtubeLink(term);
    if (link?.channelId) {
        query.value = "";
        return openChannel(link);
    }
    startResults();
    const generation = ++searchGeneration;
    searching.value = true;
    searchError.value = "";
    searchChannel.value = null;
    searchOffset.value = null;
    searchResults.value = [];
    searchedQuery.value = term;
    try {
        if (!link && looksLikeLink(term)) throw new Error("Paste a YouTube video or channel link.");
        const results = link ? await api.video(link.id) : await api.search(term);
        if (generation !== searchGeneration) return;
        if (!link) rememberQuery(term);
        searchResults.value = (results.items ?? []).map(item =>
            link?.start != null && (!item.duration || link.start < item.duration)
                ? { ...item, startSeconds: link.start }
                : item,
        );
        searchChannel.value = results.channel;
        searchOffset.value = results.nextOffset;
    } catch (error) {
        if (generation === searchGeneration) searchError.value = error.message;
    } finally {
        if (generation === searchGeneration) searching.value = false;
    }
}
async function moreVideos() {
    const isSearch = view.value === "search";
    const current = isSearch ? searchResults.value : channel.value.items;
    const offset = isSearch ? searchOffset.value : channel.value.nextOffset;
    if (!offset || paging.value) return;
    paging.value = true;
    let pageLoaded = false;
    try {
        const page = isSearch
            ? await api.search(searchedQuery.value, offset)
            : await api.channel(channelId.value, offset);
        if (current !== (isSearch ? searchResults.value : channel.value.items)) return;
        const seen = new Set(current.map(item => item.id));
        for (const item of page.items ?? []) {
            if (!seen.has(item.id)) current.push(item);
            seen.add(item.id);
        }
        if (isSearch) searchOffset.value = page.nextOffset;
        else channel.value.nextOffset = page.nextOffset;
        pageLoaded = true;
    } catch (error) {
        showToast(error.message, true);
    } finally {
        paging.value = false;
        // Observe again so a sentinel that is still on screen asks for the next page.
        if (pageLoaded) {
            await nextTick();
            observePageSentinel(pageSentinel.value);
        }
    }
}
async function play(item) {
    const request = ++intent,
        page = navigation;
    try {
        showToast(`Loading “${item.title}”…`);
        const queued = state.value.queue.find(row => row.id === item.id);
        const result = await api.play(queued ? { ...queued, ...item } : item);
        if (request !== intent || result.nowPlaying?.id !== item.id) return;
        applyState(result);
        if (page === navigation) navigate("queue");
        if (!result.nowPlaying.startedFrom) showToast(`Playing “${item.title}”`);
    } catch (error) {
        if (request === intent) showToast(error.message, true);
    }
}
async function control(payload) {
    try {
        await api.control(payload);
    } catch (error) {
        showToast(error.message, true);
    }
}
let scrubRevision = 0;
function previewScrub(value) {
    scrubRevision++;
    scrubbing.value = true;
    scrubberPosition.value = value;
}
function cancelScrub() {
    scrubRevision++;
    scrubbing.value = false;
    scrubberPosition.value = state.value.playback.currentTime;
}
async function commitScrub(value, token) {
    if (token !== state.value.playback.playToken) return cancelScrub();
    const seconds = Math.min(Math.max(Number(value) || 0, 0), Number(state.value.playback.duration) || 0);
    previewScrub(seconds);
    const revision = scrubRevision;
    state.value.playback.currentTime = seconds;
    nowPlayingSession?.sync();
    await control({ action: "seek", seconds, startToken: token });
    if (revision === scrubRevision) scrubbing.value = false;
}
function normalizedVolume() {
    const volume = Math.min(Math.max(Math.round(Number(volumePosition.value) || 0), 0), 100);
    volumePosition.value = volume;
    state.value.playback.volume = volume;
    return volume;
}
function sendPendingVolume() {
    if (volumeRequest) return volumeRequest;
    volumeRequest = (async () => {
        while (pendingVolume !== null) {
            const volume = pendingVolume;
            pendingVolume = null;
            try {
                await api.control({ action: "volume", volume });
            } catch (error) {
                showToast(error.message, true);
            }
        }
    })().finally(() => {
        volumeRequest = null;
        if (pendingVolume !== null) void sendPendingVolume();
    });
    return volumeRequest;
}
function updateVolume() {
    if (!adjustingVolume.value) volumeInteraction += 1;
    adjustingVolume.value = true;
    pendingVolume = normalizedVolume();
    void sendPendingVolume();
}
async function finishVolume() {
    const interaction = volumeInteraction;
    pendingVolume = normalizedVolume();
    do {
        await sendPendingVolume();
    } while (volumeRequest || pendingVolume !== null);
    if (interaction === volumeInteraction) adjustingVolume.value = false;
}
async function openChannel(item) {
    if (!item.channelId) return;
    if (view.value !== "channel") previousView.value = view.value;
    const id = item.channelId;
    channelId.value = id;
    view.value = "channel";
    channelLoading.value = true;
    channel.value = { title: item.channelName || "", items: [] };
    try {
        const result = await api.channel(id);
        // A slow answer for a channel that was left must not replace the current one.
        if (channelId.value === id) channel.value = { ...result, items: result.items ?? [] };
    } catch (error) {
        if (channelId.value === id) showToast(error.message, true);
    } finally {
        if (channelId.value === id) channelLoading.value = false;
    }
}
function navigate(next) {
    const focusSearch = next === "search" && (view.value === "search" || (!searchedQuery.value && !searching.value));
    if (next === "settings" && view.value !== "settings") settingsReturn.value = view.value;
    if (["home", "search", "queue"].includes(next)) lastYoutubeView.value = next;
    view.value = next;
    if (focusSearch) nextTick(() => searchInput.value?.focus());
    if (next === "home" && !homeLoaded.value) void loadHome();
}
// --- addresses -------------------------------------------------------------
// Every page has its own address, so the browser's Back button and the phone's
// back gesture move through the app, and a reload stays on the same page.
const REQUEST_SECTIONS = ["movies", "tvshows", "activity"];

const routeHash = computed(() => {
    switch (view.value) {
        case "search":
        case "queue":
            return `#/youtube/${view.value}`;
        case "channel":
            return `#/youtube/channel/${encodeURIComponent(channelId.value)}`;
        case "kodi-library":
            return `#/library/${libraryType.value}`;
        case "kodi-detail":
            return `#/library/${libraryType.value}/${encodeURIComponent(detailId.value)}`;
        case "request-browser":
            return `#/requests/${requestSection.value}`;
        case "remote":
        case "settings":
            return `#/${view.value}`;
        default:
            return "#/youtube";
    }
});
function applyRoute(hash) {
    const { area, section, id } = parseRoute(hash);
    if (area === "library") {
        rememberMode("kodi");
        libraryType.value = section === "tvshows" ? "tvshows" : "movies";
        if (id) void openKodiItem({ id });
        else void openLibrary(libraryType.value);
    } else if (area === "requests") {
        rememberMode("requests");
        openRequests(REQUEST_SECTIONS.includes(section) ? section : "movies");
    } else if (area === "remote" || area === "settings") {
        navigate(area);
    } else {
        rememberMode("youtube");
        if (section === "channel" && id) {
            if (view.value !== "channel" || channelId.value !== id) void openChannel({ channelId: id });
        } else navigate(["search", "queue"].includes(section) ? section : "home");
    }
}
const { back, switchTab } = useHistory(routeHash, applyRoute, goToModeHome);
function goBack(fallback) {
    back(() => (fallback === "kodi-library" ? void openLibrary() : navigate(fallback)));
}
watch(
    routeHash,
    () => {
        navigation++;
        detailsGeneration++;
        stopRepeat();
    },
    { flush: "sync" },
);
function rememberMode(next) {
    mode.value = next;
    writePreference("mode", next);
}
function goToModeHome() {
    if (mode.value === "kodi") void openLibrary(libraryType.value);
    else if (mode.value === "requests") openRequests(requestSection.value);
    else navigate("home");
}
function toggleSettings() {
    navigate(view.value === "settings" ? settingsReturn.value : "settings");
}
function openNowPlaying() {
    if (activeSource.value !== "youtube") return navigate("remote");
    rememberMode("youtube");
    navigate("queue");
}
// Follow the same order and actions as the top bar. On detail pages the
// first tap returns to the list, where the next tap advances the section.
const repeatTarget = computed(() => {
    const sections = sectionTabs.value;
    if (!sections.length) return null;
    const index = sections.findIndex(section => section.active);
    if (view.value === "kodi-detail" || view.value === "channel") return sections[index];
    return sections[(index + 1) % sections.length];
});
const repeatHint = computed(() => (repeatTarget.value ? `Tap again for ${repeatTarget.value.label}` : undefined));
function selectMainTab(next) {
    if (next === "remote") return navigate("remote");
    switchTab(() => {
        if (mainTab.value === next && repeatTarget.value) return repeatTarget.value.go();
        setMode(next);
    });
}
function setMode(next) {
    if (next === "kodi") return openLibrary();
    rememberMode(next);
    if (next === "youtube") navigate(lastYoutubeView.value);
    else openRequests(requestSection.value);
}
function openRequests(section) {
    requestSection.value = section;
    navigate("request-browser");
}
async function openLibrary(type = libraryType.value) {
    rememberMode("kodi");
    libraryType.value = type;
    navigate("kodi-library");
    await loadKodiLibrary();
}
function inferredCurrentSeason(seasons) {
    const regular = seasons.filter(season => season.number > 0);
    const candidates = regular.filter(
        (season, index) =>
            season.watchedCount > 0 &&
            season.watchedCount < season.episodes.length &&
            regular.slice(0, index).every(previous => previous.watchedCount === previous.episodes.length),
    );
    return candidates.length === 1 ? candidates[0].number : null;
}
function toggleSeason(number) {
    const next = new Set(expandedSeasons.value);
    if (next.has(number)) next.delete(number);
    else next.add(number);
    expandedSeasons.value = next;
}
async function openKodiItem(item) {
    const id = String(item.id);
    detailId.value = id;
    view.value = "kodi-detail";
    const generation = ++detailsGeneration;
    detailLoading.value = true;
    selectedItem.value = null;
    expandedSeasons.value = new Set();
    try {
        const details = await api.kodiDetails(libraryType.value, id);
        if (generation !== detailsGeneration || detailId.value !== id || view.value !== "kodi-detail") return;
        selectedItem.value = details;
        await nextTick();
        const seasons = groupedSeasons.value;
        // Open the season being watched; a show with a single season is simply open.
        const current = seasons.length === 1 ? seasons[0].number : inferredCurrentSeason(seasons);
        expandedSeasons.value = current === null ? new Set() : new Set([current]);
    } catch (error) {
        if (generation !== detailsGeneration || detailId.value !== id) return;
        showToast(error.message, true);
        navigate("kodi-library");
    } finally {
        if (generation === detailsGeneration) detailLoading.value = false;
    }
}
async function playKodiItem(item, resume = false) {
    const request = ++intent,
        page = navigation;
    try {
        await api.kodiPlay(item.type, item.id, resume);
        if (request !== intent) return;
        invalidate();
        if (view.value === "kodi-library" && navigation !== page) void loadKodiLibrary();
        showToast(resume ? "Resuming" : "Playing");
        if (navigation === page) navigate("remote");
    } catch (error) {
        showToast(error.message, true);
    }
}
async function toggleWatched(item) {
    try {
        await api.kodiWatched(item.type, item.id, !item.watched);
        item.watched = !item.watched;
        const cached = libraryItems.value.find(entry => entry.id === item.id && entry.type === item.type);
        if (cached) cached.watched = item.watched;
        if (item.watched) item.progress = 0;
        void loadKodiLibrary(true);
    } catch (error) {
        showToast(error.message, true);
    }
}
async function remote(action, value) {
    if (["stop", "next", "previous"].includes(action)) intent++;
    try {
        await api.kodiInput(action, value);
    } catch (error) {
        showToast(error.message, true);
    }
}
let repeatDelay;
let repeatInterval;
let inputBusy = false;
async function tap(action) {
    navigator.vibrate?.(8);
    inputBusy = true;
    try {
        await remote(action);
    } finally {
        inputBusy = false;
    }
}
// The pad works like a clickpad: press an edge or the centre, hold an edge to
// repeat, or swipe anywhere on it to move step by step.
let padGesture = null;
let suppressPadClick = false;
function stopRepeat() {
    clearTimeout(repeatDelay);
    clearInterval(repeatInterval);
}
function padDown(event) {
    if (event.button) return;
    suppressPadClick = false;
    padGesture = { x: event.clientX, y: event.clientY };
    stopRepeat();
    const direction = event.target.closest?.(".dpad-dir")?.dataset.direction;
    if (!direction) return;
    repeatDelay = setTimeout(() => {
        suppressPadClick = true;
        void tap(direction);
        repeatInterval = setInterval(() => {
            if (!inputBusy) void tap(direction);
        }, 140);
    }, 420);
}
function padMove(event) {
    if (!padGesture) return;
    const dx = event.clientX - padGesture.x;
    const dy = event.clientY - padGesture.y;
    if (Math.max(Math.abs(dx), Math.abs(dy)) < 34) return;
    stopRepeat();
    suppressPadClick = true;
    padGesture = { x: event.clientX, y: event.clientY };
    void tap(Math.abs(dx) > Math.abs(dy) ? (dx > 0 ? "right" : "left") : dy > 0 ? "down" : "up");
}
function padUp() {
    padGesture = null;
    stopRepeat();
}
// A press that turned into a hold or a swipe must not also count as a click.
function padClick(event) {
    if (!suppressPadClick) return;
    suppressPadClick = false;
    event.stopPropagation();
    event.preventDefault();
}
function toggleMute() {
    if (volumePosition.value > 0) {
        volumeBeforeMute.value = volumePosition.value;
        volumePosition.value = 0;
    } else volumePosition.value = volumeBeforeMute.value || 50;
    updateVolume();
    void finishVolume();
}
function openTextSheet() {
    textValue.value = "";
    textSheet.value = true;
    nextTick(() => textInput.value?.focus());
}
function submitText() {
    const value = textValue.value.trim();
    if (!value) return;
    textSheet.value = false;
    void remote("text", value);
}
const remoteKeys = {
    ArrowUp: "up",
    ArrowDown: "down",
    ArrowLeft: "left",
    ArrowRight: "right",
    Backspace: "back",
    Escape: "back",
};
function onRemoteKey(event) {
    if (textSheet.value) {
        if (event.key === "Escape") textSheet.value = false;
        return;
    }
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const tag = event.target?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
    // "/" jumps to the YouTube search from anywhere.
    if (event.key === "/" && !document.body.classList.contains("request-dialog-open")) {
        event.preventDefault();
        rememberMode("youtube");
        navigate("search");
        nextTick(() => searchInput.value?.focus());
        return;
    }
    if (view.value !== "remote") return;
    const onButton = tag === "BUTTON";
    if (remoteKeys[event.key]) {
        event.preventDefault();
        if (kodiRemote.value) void tap(remoteKeys[event.key]);
        else if (event.key === "ArrowLeft" || event.key === "ArrowRight")
            void control({ action: "seekBy", seconds: event.key === "ArrowLeft" ? -10 : 10 });
        else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
            volumePosition.value += event.key === "ArrowUp" ? 5 : -5;
            void finishVolume();
        } else goBack("home");
    } else if (event.key === "Enter" && !onButton) {
        event.preventDefault();
        void (kodiRemote.value ? tap("select") : control({ action: "playpause" }));
    } else if (event.key === " " && !onButton) {
        event.preventDefault();
        void control({ action: "playpause" });
    } else if (event.key === "m") toggleMute();
}
function observeHomeSentinel(element) {
    homeObserver?.disconnect();
    homeObserver = null;
    if (!element || !home.value.nextPageToken) return;
    homeObserver = new IntersectionObserver(
        entries => {
            if (entries.some(entry => entry.isIntersecting)) void loadMoreHome();
        },
        { rootMargin: "600px 0px" },
    );
    homeObserver.observe(element);
}
watch(homeSentinel, observeHomeSentinel);
// Search results and channels keep loading as the end comes near, like the home feed.
function observePageSentinel(element) {
    pageObserver?.disconnect();
    pageObserver = null;
    // The buttons stay as a fallback where the browser has no IntersectionObserver.
    if (!element || typeof IntersectionObserver === "undefined") return;
    pageObserver = new IntersectionObserver(
        entries => {
            if (entries.some(entry => entry.isIntersecting)) void moreVideos();
        },
        { rootMargin: "600px 0px" },
    );
    pageObserver.observe(element);
}
watch(pageSentinel, observePageSentinel);
watch(
    () => [activeSource.value, state.value.nowPlaying?.id],
    () => void loadWatchContext(),
);
watch(
    () => [state.value.nowPlaying?.title, state.value.playback.paused],
    ([title, paused]) => (document.title = title ? `${paused ? "❚❚" : "▶"} ${title} · Lichtsaal` : "Lichtsaal"),
);
// In-app notifications stay live even outside the Requests tab. Do not replay old matches.
watch(
    () => identity.value.household || identity.value.admin,
    (allowed, _, onCleanup) => {
        if (!allowed || !("EventSource" in window)) return;
        const events = new EventSource("/api/media/v1/events?live=monitors");
        events.addEventListener("request.created", event => {
            const { title, scope } = JSON.parse(event.data).payload;
            const episode = scope.kind === "episode" ? ` · S${scope.season} E${scope.episode}` : "";
            showToast(`Release found · ${title}${episode}`, false, {
                label: "Activity",
                run: () => openRequests("activity"),
            });
        });
        onCleanup(() => events.close());
    },
    { immediate: true },
);

onMounted(async () => {
    window.addEventListener("keydown", onRemoteKey);
    nowPlayingSession = createNowPlayingSession({
        getMedia: () => ({ ...state.value.nowPlaying, ...state.value.playback }),
        control,
    });
    try {
        await refreshStatus();
    } catch {
        // The banner says the app is unreachable; the connection keeps retrying.
        offline.value = true;
    }
});
onUnmounted(() => {
    intent++;
    statusGeneration++;
    detailsGeneration++;
    homeGeneration++;
    contextRequest++;
    window.removeEventListener("keydown", onRemoteKey);
    stopRepeat();
    homeObserver?.disconnect();
    pageObserver?.disconnect();
    nowPlayingSession?.destroy();
    clearTimeout(toastTimer);
});
</script>
