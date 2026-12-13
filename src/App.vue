<template>
    <div class="app-shell">
        <header class="topbar">
            <button class="brand" aria-label="KodiYT-Remote" @click="goToModeHome">
                <span class="brand-mark" :class="{ kodi: mode === 'kodi', requests: mode === 'requests' }"
                    ><UiIcon :name="mode === 'kodi' ? 'tv' : mode === 'requests' ? 'discover' : 'play'" /></span
                ><span>KodiYT-Remote</span>
            </button>
            <nav v-if="sectionTabs.length" class="section-tabs" aria-label="Sections">
                <button
                    v-for="tab in sectionTabs"
                    :key="tab.id"
                    :class="{ active: tab.active }"
                    :aria-current="tab.active ? 'page' : undefined"
                    @click="tab.go()"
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
            <span>Can’t reach KodiYT. Check that the app is open on your computer — reconnecting…</span>
        </div>

        <main>
            <section v-if="view === 'home'" class="page">
                <div class="page-heading">
                    <div>
                        <p class="eyebrow">Browse</p>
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
                    @play="play"
                    @queue="enqueue"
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
                    <form class="searchbox" @submit.prevent="runSearch">
                        <input
                            ref="searchInput"
                            v-model="query"
                            type="search"
                            aria-label="Search YouTube"
                            placeholder="Search videos and channels"
                            autocomplete="off"
                            enterkeyhint="search"
                        />
                        <button class="button primary" :disabled="searching">
                            {{ searching ? "Searching…" : "Search" }}
                        </button>
                    </form>
                </div>
                <div v-if="!searching && !searchResults.length" class="empty-state">
                    <UiIcon name="search" />
                    <template v-if="searchedQuery">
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
                    @play="play"
                    @queue="enqueue"
                    @download="downloadVideo"
                    @channel="openChannel"
                />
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
                    @play="play"
                    @queue="enqueue"
                    @download="downloadVideo"
                    @channel="openChannel"
                />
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
                            <p>{{ state.nowPlaying.channelName }}</p>
                        </div>
                        <input
                            v-model.number="scrubberPosition"
                            class="scrubber"
                            type="range"
                            min="0"
                            :max="state.playback.duration || 0"
                            step="1"
                            aria-label="Playback position"
                            :disabled="!state.playback.duration"
                            :style="{ '--progress': progress + '%', '--segments': segmentGradient }"
                            @input="scrubbing = true"
                            @change="commitScrub"
                        />
                        <div class="time-row">
                            <span>{{ formatTime(scrubberPosition) }}</span
                            ><span>{{ formatTime(state.playback.duration) }}</span>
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
                            <span v-if="state.queue.length">{{ state.queue.length }}</span>
                        </div>
                        <div v-if="state.queue.length" class="queue-list">
                            <article v-for="(item, index) in state.queue" :key="item.queueId" class="queue-item">
                                <button class="queue-main" @click="play(item)">
                                    <span>{{ index + 1 }}</span
                                    ><img :src="item.thumbnail" alt="" /><span
                                        ><strong>{{ item.title }}</strong
                                        ><small>{{ item.channelName }}</small></span
                                    >
                                </button>
                                <div class="queue-actions">
                                    <button :disabled="index === 0" aria-label="Move up" @click="move(item, 'up')">
                                        <UiIcon name="chevron-up" /></button
                                    ><button
                                        :disabled="index === state.queue.length - 1"
                                        aria-label="Move down"
                                        @click="move(item, 'down')"
                                    >
                                        <UiIcon name="chevron-down" /></button
                                    ><button aria-label="Remove" @click="remove(item)"><UiIcon name="close" /></button>
                                </div>
                            </article>
                        </div>
                        <p v-else class="queue-empty">
                            Nothing queued. Choose “Add to queue” from any video’s menu and it plays when this one ends.
                        </p>
                    </div>

                    <aside v-if="activeSource === 'youtube'" class="recommendations-panel">
                        <div class="context-heading">
                            <h2>Recommended</h2>
                            <span v-if="watchContext.source" class="source-badge">{{
                                watchContext.source === "youtube-auth" ? "Personalized" : "Public"
                            }}</span>
                        </div>
                        <div v-if="contextLoading" class="context-loading"><span /><span /><span /></div>
                        <div v-else-if="watchContext.recommendations.length" class="recommendation-list">
                            <article v-for="item in watchContext.recommendations.slice(0, 12)" :key="item.id">
                                <button class="recommendation-main" @click="play(item)">
                                    <img :src="item.thumbnail" alt="" loading="lazy" /><span
                                        ><strong>{{ item.title }}</strong
                                        ><small>{{ item.channelName }}</small></span
                                    >
                                </button>
                                <button
                                    class="recommendation-queue"
                                    :aria-label="`Add ${item.title} to queue`"
                                    @click="enqueue(item)"
                                >
                                    <UiIcon name="add" />
                                </button>
                            </article>
                        </div>
                        <div v-else-if="contextError" class="context-empty">
                            <p>{{ contextError }}</p>
                            <button class="text-button" @click="loadWatchContext(true)">Try again</button>
                        </div>
                        <p v-else class="muted">No recommendations available.</p>
                    </aside>

                    <section v-if="state.nowPlaying && activeSource === 'youtube'" class="comments-section">
                        <div class="section-heading">
                            <h2>Comments</h2>
                            <span v-if="watchContext.comments.length">{{ watchContext.comments.length }}</span>
                        </div>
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
                                    <p>{{ comment.text }}</p>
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
                                                      : `${comment.replyCount || comment.replies.length} replies`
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
                                                <p>{{ reply.text }}</p>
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
                    </section>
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
                    <div class="library-tools">
                        <input
                            v-model="libraryQuery"
                            type="search"
                            :aria-label="`Search ${libraryType === 'movies' ? 'movies' : 'shows'}`"
                            :placeholder="`Search ${libraryType === 'movies' ? 'movies' : 'shows'}`"
                        /><select v-model="libraryFilter" aria-label="Filter by watched state">
                            <option value="all">All</option>
                            <option value="unwatched">Unwatched</option>
                            <option value="watched">Watched</option></select
                        ><button class="button secondary" @click="loadKodiLibrary(true)">Refresh</button>
                    </div>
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
                <div v-else class="poster-grid">
                    <button
                        v-for="item in filteredLibrary"
                        :key="item.id"
                        class="poster-card"
                        @click="openKodiItem(item)"
                    >
                        <span class="poster-art"
                            ><img v-if="item.poster" :src="item.poster" alt="" loading="lazy" /><span v-else
                                ><UiIcon name="film" /></span
                            ><i v-if="item.watched"><UiIcon name="check" /></i
                            ><b v-if="item.progress" :style="{ width: item.progress * 100 + '%' }" /></span
                        ><strong>{{ item.title }}</strong
                        ><small>{{ item.year || (item.episode ? `${item.episode} episodes` : "") }}</small>
                    </button>
                </div>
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
                                <div class="button-row detail-actions">
                                    <button
                                        v-if="libraryType === 'movies'"
                                        class="button primary"
                                        @click="playKodiItem(selectedItem, selectedItem.progress > 0)"
                                    >
                                        {{ selectedItem.progress ? "Resume" : "Play" }}</button
                                    ><button class="button secondary" @click="toggleWatched(selectedItem)">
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
                                    <article v-for="episode in season.episodes" :key="episode.id">
                                        <button
                                            class="episode-main"
                                            @click="playKodiItem(episode, episode.progress > 0)"
                                        >
                                            <span class="episode-number">E{{ episode.episode }}</span
                                            ><span
                                                ><strong>{{ episode.title }}</strong
                                                ><small>{{
                                                    episode.runtime ? formatRuntime(episode.runtime) : ""
                                                }}</small></span
                                            ><span class="episode-play"
                                                ><UiIcon name="play" class="solid"
                                            /></span></button
                                        ><button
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
                :section="requestSection"
                @open-activity="openRequests('activity')"
                @open-library="openLibrary"
                @open-settings="navigate('settings')"
            />

            <section v-else-if="view === 'remote'" class="remote">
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
                            ><input
                                v-model.number="scrubberPosition"
                                class="scrubber"
                                type="range"
                                min="0"
                                :max="state.playback.duration || 0"
                                step="1"
                                aria-label="Playback position"
                                :disabled="!state.playback.duration"
                                :style="{ '--progress': progress + '%', '--segments': segmentGradient }"
                                @input="scrubbing = true"
                                @change="commitScrub"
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

                <div class="remote-pad" :class="{ simple: !kodiRemote }">
                    <template v-if="kodiRemote">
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
                    </template>
                    <div
                        class="dpad"
                        role="group"
                        :aria-label="
                            kodiRemote
                                ? 'Navigation pad. Press, hold or swipe.'
                                : 'Playback pad. Up and down change the volume, left and right skip ten seconds.'
                        "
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
                        <button
                            class="dpad-ok"
                            :aria-label="kodiRemote ? 'Select' : state.playback.paused ? 'Play' : 'Pause'"
                            @click="kodiRemote ? tap('select') : control({ action: 'playpause' })"
                        >
                            <template v-if="kodiRemote">OK</template>
                            <UiIcon v-else :name="state.playback.paused ? 'play' : 'pause'" class="solid" />
                        </button>
                    </div>
                </div>

                <div class="transport">
                    <button class="icon-button" aria-label="Previous" @click="remote('previous')">
                        <UiIcon name="previous" /></button
                    ><button
                        class="icon-button"
                        aria-label="Back ten seconds"
                        @click="control({ action: 'seekBy', seconds: -10 })"
                    >
                        <UiIcon name="replay" label="10" /></button
                    ><button
                        class="play-button"
                        :class="{ busy: state.playback.buffering }"
                        :aria-label="state.playback.paused ? 'Play' : 'Pause'"
                        @click="control({ action: 'playpause' })"
                    >
                        <UiIcon :name="state.playback.paused ? 'play' : 'pause'" class="solid" /></button
                    ><button
                        class="icon-button"
                        aria-label="Forward ten seconds"
                        @click="control({ action: 'seekBy', seconds: 10 })"
                    >
                        <UiIcon name="skip" label="10" /></button
                    ><button class="icon-button" aria-label="Next" @click="remote('next')">
                        <UiIcon name="next" />
                    </button>
                </div>

                <div class="remote-extras" :class="{ pair: !kodiRemote }">
                    <template v-if="kodiRemote">
                        <button @click="openTextSheet"><UiIcon name="keyboard" />Keyboard</button
                        ><button @click="tap('osd')"><UiIcon name="osd" />Controls</button>
                    </template>
                    <button v-else :disabled="!state.nowPlaying" @click="openNowPlaying">
                        <UiIcon name="queue" />{{ activeSource === "youtube" ? "Queue" : "Now playing" }}
                    </button>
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
                <VPNSettings />
                <div class="settings-card">
                    <div class="settings-title">
                        <div>
                            <h2>Player</h2>
                            <p>Where videos play. The built-in player needs no setup.</p>
                        </div>
                        <span class="badge" :class="status?.kodiConnected ? 'good' : 'warn'">{{
                            status?.kodiConnected ? "Ready" : "Not ready"
                        }}</span>
                    </div>
                    <div class="segmented" role="tablist" aria-label="Player">
                        <button
                            type="button"
                            role="tab"
                            :aria-selected="playerInfo.player === 'builtin'"
                            :class="{ active: playerInfo.player === 'builtin' }"
                            :disabled="!playerInfo.builtinAvailable"
                            @click="choosePlayer('builtin')"
                        >
                            Built-in player
                        </button>
                        <button
                            type="button"
                            role="tab"
                            :aria-selected="playerInfo.player === 'kodi'"
                            :class="{ active: playerInfo.player === 'kodi' }"
                            @click="choosePlayer('kodi')"
                        >
                            Kodi
                        </button>
                    </div>
                    <p v-if="playerInfo.player === 'builtin'" class="muted player-hint">
                        {{
                            playerInfo.screenAttached
                                ? "Videos play in the KodiYT window on this computer."
                                : "Open the KodiYT app on this computer to play videos. The library and downloads work without it."
                        }}
                    </p>
                    <p v-if="playerError" class="error-text">{{ playerError }}</p>
                    <template v-if="playerInfo.player === 'kodi'">
                        <div class="discovery-row">
                            <div>
                                <strong>Find Kodi automatically</strong
                                ><span
                                    >Uses Kodi Zeroconf announcements, then checks known LAN devices on standard
                                    ports.</span
                                >
                            </div>
                            <button class="button secondary" :disabled="discovering" @click="discoverKodi">
                                {{ discovering ? "Searching…" : "Find devices" }}
                            </button>
                        </div>
                        <div v-if="discoveredDevices.length" class="device-list">
                            <button
                                v-for="device in discoveredDevices"
                                :key="device.address"
                                @click="selectKodi(device)"
                            >
                                <span class="device-icon"><UiIcon name="tv" /></span
                                ><span
                                    ><strong>{{ device.name || device.host }}</strong
                                    ><small
                                        >{{ device.address }} · {{ device.source
                                        }}<template v-if="device.requiresAuth"> · password required</template></small
                                    ></span
                                ><span>Use</span>
                            </button>
                        </div>
                        <p v-else-if="discoveryComplete" class="muted">
                            No Kodi device answered. Make sure HTTP control and Zeroconf announcements are enabled in
                            Kodi, then try again.
                        </p>
                        <label class="field"
                            ><span>Address</span
                            ><input v-model="kodiForm.address" placeholder="http://192.168.1.50:8080/jsonrpc"
                        /></label>
                        <div class="field-row">
                            <label class="field"
                                ><span>Username</span
                                ><input v-model="kodiForm.username" autocomplete="username" /></label
                            ><label class="field"
                                ><span>Password</span
                                ><input
                                    v-model="kodiForm.password"
                                    type="password"
                                    autocomplete="current-password"
                                    :placeholder="
                                        status?.kodi?.passwordConfigured ? 'Saved — leave blank to keep' : ''
                                    "
                            /></label>
                        </div>
                        <div class="button-row">
                            <button class="button secondary" :disabled="saving" @click="testKodi">
                                Test connection</button
                            ><button class="button primary" :disabled="saving" @click="saveKodi">Save Kodi</button>
                        </div>
                        <p v-if="settingsMessage" :class="settingsError ? 'error-text' : 'success-text'">
                            {{ settingsMessage }}
                        </p>
                        <details>
                            <summary>Kodi not found?</summary>
                            <p>
                                On Kodi, open Settings → Services → Control, enable HTTP control, and enter the address
                                shown by Kodi. This is the only Kodi-side setup required.
                            </p>
                        </details>
                    </template>
                </div>
                <div class="settings-card">
                    <div class="settings-title">
                        <div>
                            <h2>YouTube account</h2>
                            <p>Loads videos as you and personalizes Home.</p>
                        </div>
                        <span class="badge" :class="status?.account?.connected ? 'good' : ''">{{
                            status?.account?.connected ? "Connected" : "Optional"
                        }}</span>
                    </div>
                    <template v-if="status?.account?.connected">
                        <p class="muted">
                            Connected as {{ status.account.label || "local YouTube session" }}. Your session remains on
                            this computer.
                        </p>
                        <div class="button-row">
                            <button class="button secondary" :disabled="accountBusy" @click="disconnectAccount">
                                Disconnect YouTube
                            </button>
                        </div>
                    </template>
                    <template v-else>
                        <template v-if="importBrowsers.length">
                            <p class="muted">
                                Use the YouTube sign-in of a browser on this computer. Videos then load as your account,
                                which avoids YouTube's "not a bot" refusals, and Home becomes personal.
                            </p>
                            <div class="button-row">
                                <button
                                    v-for="browser in importBrowsers"
                                    :key="browser.id"
                                    class="button primary"
                                    :disabled="accountBusy"
                                    @click="importAccount(browser)"
                                >
                                    {{ accountBusy ? "Connecting…" : `Use my ${browser.name} sign-in` }}
                                </button>
                            </div>
                            <p class="muted small">
                                Only YouTube and Google cookies are read and they stay on this computer. Chrome asks for
                                your Mac password once to unlock them; Firefox does not.
                            </p>
                        </template>
                        <p class="muted">
                            {{ importBrowsers.length ? "Or sign in" : "Sign in" }} in a separate Chrome window on this
                            computer, then return here and finish connecting.
                        </p>
                        <div v-if="browserAuth.ready" class="browser-instructions">
                            <strong>Chrome is open</strong
                            ><span>Complete the YouTube sign-in in that window, then select Finish connecting.</span>
                        </div>
                        <p v-else-if="!browserAuth.supported && browserChecked" class="error-text">
                            Chrome or Chromium was not found on the KodiYT-Remote computer. Install it or set
                            <code>YOUTUBE_BROWSER_EXECUTABLE</code>.
                        </p>
                        <div class="button-row">
                            <button
                                v-if="browserAuth.ready"
                                class="button secondary"
                                :disabled="accountBusy"
                                @click="stopAccountBrowser"
                            >
                                Close Chrome
                            </button>
                            <button
                                v-if="!browserAuth.ready"
                                class="button primary"
                                :disabled="accountBusy || (!browserAuth.supported && browserChecked)"
                                @click="startAccountBrowser"
                            >
                                {{ accountBusy ? "Opening…" : "Open YouTube sign-in" }}
                            </button>
                            <button
                                v-else
                                class="button primary"
                                :disabled="accountBusy"
                                @click="completeAccountBrowser"
                            >
                                {{ accountBusy ? "Connecting…" : "Finish connecting" }}
                            </button>
                        </div>
                    </template>
                    <p v-if="accountMessage" :class="accountError ? 'error-text' : 'success-text'">
                        {{ accountMessage }}
                    </p>
                </div>
                <IndexerSettings />
                <div class="settings-card">
                    <div class="settings-title">
                        <div>
                            <h2>TMDB catalog</h2>
                            <p>
                                Movie and TV search already works without setup. Adding a free TMDB token gives richer
                                descriptions and artwork.
                            </p>
                        </div>
                        <span class="badge" :class="tmdbSettings.configured ? 'good' : ''">{{
                            tmdbSettings.configured ? (tmdbSettings.managed ? "Managed" : "Connected") : "Optional"
                        }}</span>
                    </div>
                    <details class="setup-guide">
                        <summary>How to get a free API Read Access Token</summary>
                        <ol>
                            <li>
                                Open
                                <a
                                    href="https://www.themoviedb.org/settings/api"
                                    target="_blank"
                                    rel="noreferrer noopener"
                                    >TMDB API settings ↗</a
                                >
                                and sign in or create an account.
                            </li>
                            <li>
                                Request a developer API key. For the application URL any address works, for example
                                <code>http://localhost</code>; describe it as a personal media library.
                            </li>
                            <li>Copy the long <strong>API Read Access Token</strong>, not the shorter v3 API key.</li>
                        </ol>
                    </details>
                    <template v-if="tmdbSettings.managed">
                        <p class="muted">
                            TMDB is configured by <code>TMDB_API_TOKEN</code>. Change that variable and restart KodiYT
                            to replace it.
                        </p>
                    </template>
                    <template v-else>
                        <label class="field"
                            ><span>API Read Access Token</span
                            ><input
                                v-model.trim="tmdbToken"
                                type="password"
                                autocomplete="new-password"
                                :placeholder="
                                    tmdbSettings.configured ? 'Saved — paste a new token to replace' : 'eyJ…'
                                "
                        /></label>
                    </template>
                    <div class="button-row">
                        <button
                            v-if="tmdbSettings.configured"
                            class="button secondary"
                            :disabled="tmdbBusy"
                            @click="testTmdb"
                        >
                            Test connection
                        </button>
                        <button
                            v-if="tmdbSettings.configured && !tmdbSettings.managed"
                            class="button secondary danger-button"
                            :disabled="tmdbBusy"
                            @click="removeTmdb"
                        >
                            Remove
                        </button>
                        <button
                            v-if="!tmdbSettings.managed"
                            class="button primary"
                            :disabled="tmdbBusy || !tmdbToken"
                            @click="saveTmdb"
                        >
                            {{ tmdbBusy ? "Checking…" : "Save and verify" }}
                        </button>
                    </div>
                    <p v-if="tmdbMessage" :class="tmdbError ? 'error-text' : 'success-text'">{{ tmdbMessage }}</p>
                    <p class="settings-footnote">
                        The token stays on this computer, is never shown again, and is used only for TMDB requests. TMDB
                        is free for non-commercial use with attribution.
                    </p>
                </div>
            </section>
        </main>

        <div v-if="showMiniPlayer" class="mini-player">
            <button class="mini-main" aria-label="Open now playing" @click="openNowPlaying">
                <img
                    v-if="state.nowPlaying.poster || state.nowPlaying.thumbnail"
                    :src="state.nowPlaying.poster || state.nowPlaying.thumbnail"
                    alt=""
                /><span
                    ><strong>{{ state.nowPlaying.title }}</strong
                    ><small>{{ state.nowPlaying.channelName || nowPlayingKicker }}</small></span
                >
            </button>
            <button
                class="mini-toggle"
                :aria-label="state.playback.paused ? 'Play' : 'Pause'"
                @click="control({ action: 'playpause' })"
            >
                <UiIcon :name="state.playback.paused ? 'play' : 'pause'" class="solid" />
            </button>
            <i class="mini-progress" :style="{ width: progress + '%' }" />
        </div>

        <div class="toast-region" role="status" aria-live="polite">
            <Transition name="toast">
                <div v-if="toast" class="toast" :class="toast.error ? 'toast-error' : ''">{{ toast.message }}</div>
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
            <button :class="{ active: mainTab === 'youtube' }" @click="setMode('youtube')">
                <span><UiIcon name="play" /></span>YouTube
            </button>
            <button :class="{ active: mainTab === 'kodi' }" @click="setMode('kodi')">
                <span><UiIcon name="library" /></span>Library
            </button>
            <button :class="{ active: mainTab === 'requests' }" @click="setMode('requests')">
                <span><UiIcon name="download" /></span>Requests
            </button>
            <button :class="{ active: mainTab === 'remote' }" @click="navigate('remote')">
                <span><UiIcon name="remote" /></span>Remote
            </button>
        </nav>
    </div>
</template>

<script setup>
import { computed, defineComponent, h, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { api } from "./api.js";
import { createNowPlayingSession } from "./nowPlayingSession.js";
import RequestBrowser from "./components/RequestBrowser.vue";
import IndexerSettings from "./components/IndexerSettings.vue";
import VPNSettings from "./components/VPNSettings.vue";

const iconPaths = {
    tv: "M4 7.5h16v11H4z M9 4l3 3.5L15 4",
    play: "M9 6l8 6-8 6z",
    discover: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M15.5 8.5l-2 5-5 2 2-5z",
    pause: "M9 7v10 M15 7v10",
    settings:
        "M12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z M12 3v2 M12 19v2 M3 12h2 M19 12h2 M5.6 5.6 7 7 M17 17l1.4 1.4 M18.4 5.6 17 7 M7 17l-1.4 1.4",
    "chevron-up": "M6 15l6-6 6 6",
    "chevron-down": "M6 9l6 6 6-6",
    "chevron-left": "M15 6l-6 6 6 6",
    "chevron-right": "M9 6l6 6-6 6",
    previous: "M7 6v12 M18 7l-8 5 8 5z",
    next: "M17 6v12 M6 7l8 5-8 5z",
    rewind: "M11 8l-6 4 6 4z M19 8l-6 4 6 4z",
    forward: "M13 8l6 4-6 4z M5 8l6 4-6 4z",
    home: "M4 11l8-7 8 7v9h-6v-6h-4v6H4z",
    back: "M9 7l-5 5 5 5 M5 12h9a5 5 0 0 1 5 5",
    info: "M12 11v6 M12 7.5v.1 M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z",
    osd: "M4 5h16v14H4z M7 9h10 M7 13h6 M7 16h4",
    keyboard: "M3 7h18v11H3z M6 10h.1 M9 10h.1 M12 10h.1 M15 10h.1 M18 10h.1 M7 14h10",
    search: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14z M16.5 16.5 20 20",
    queue: "M4 7h11 M4 12h11 M4 17h7 M16 14l5 3-5 3z",
    add: "M12 5v14 M5 12h14",
    remote: "M8 3h8v18H8z M12 7.5v.1 M12 12v.1 M12 16v.1",
    download: "M12 4v11 M7 11l5 5 5-5 M5 20h14",
    film: "M4 5h16v14H4z M8 5v14 M16 5v14 M4 9.5h4 M4 14.5h4 M16 9.5h4 M16 14.5h4",
    library: "M5 4v16 M9.5 4v16 M13.5 5.5l5 13.5",
    volume: "M4 10v4h4l5 4V6L8 10z M16 9a4 4 0 0 1 0 6 M18 6a8 8 0 0 1 0 12",
    mute: "M4 10v4h4l5 4V6L8 10z M16.5 9.5l5 5 M21.5 9.5l-5 5",
    menu: "M4 7h16 M4 12h16 M4 17h16",
    close: "M6 6l12 12 M18 6 6 18",
    stop: "M7 7h10v10H7z",
    more: "M12 5.5v.1 M12 12v.1 M12 18.5v.1",
    minus: "M5 12h14",
    check: "M5 12.5l4.5 4.5L19 7.5",
    grid: "M4 4h7v7H4z M13 4h7v7h-7z M4 13h7v7H4z M13 13h7v7h-7z",
    rows: "M4 5h16v6H4z M4 14h16v6H4z",
    refresh: "M19 12a7 7 0 1 1-2.2-5.1 M19 4v4h-4",
    replay: "M9 6h3a7 7 0 1 1-7 7 M12 3 9 6l3 3",
    skip: "M15 6h-3a7 7 0 1 0 7 7 M12 3l3 3-3 3",
};
const UiIcon = defineComponent({
    props: { name: { type: String, required: true }, label: { type: String, default: "" } },
    setup(props) {
        return () =>
            h("svg", { class: "ui-icon", viewBox: "0 0 24 24", "aria-hidden": "true" }, [
                h("path", { d: iconPaths[props.name] || iconPaths.info }),
                props.label ? h("text", { x: 12, y: 15.4, "text-anchor": "middle" }, props.label) : null,
            ]);
    },
});

const MediaGrid = defineComponent({
    props: { items: { type: Array, default: () => [] }, loading: Boolean, rich: Boolean },
    emits: ["play", "queue", "download", "channel"],
    setup(props, { emit }) {
        const openMenu = ref(null);
        const closeMenus = () => (openMenu.value = null);
        onMounted(() => document.addEventListener("click", closeMenus));
        onUnmounted(() => document.removeEventListener("click", closeMenus));
        const action = (event, name, item) => {
            event.stopPropagation();
            openMenu.value = null;
            emit(name, item);
        };
        return () =>
            h(
                "div",
                { class: ["media-grid", { "rich-grid": props.rich }] },
                props.loading && !props.items.length
                    ? Array.from({ length: 8 }, (_, i) =>
                          h("div", { class: "media-card skeleton", key: i }, [
                              h("div", { class: "thumb" }),
                              h("div", { class: "line" }),
                              h("div", { class: "line short" }),
                          ]),
                      )
                    : props.items.map(item =>
                          h("article", { class: "media-card", key: item.id }, [
                              h(
                                  "button",
                                  {
                                      class: "thumbnail-button",
                                      onClick: () => emit("play", item),
                                      "aria-label": `Play ${item.title}`,
                                  },
                                  [
                                      h("img", { src: item.thumbnail, alt: "", loading: "lazy" }),
                                      h("span", { class: "play-overlay" }, h(UiIcon, { name: "play", class: "solid" })),
                                      item.duration ? h("small", formatTime(item.duration)) : null,
                                  ],
                              ),
                              h("div", { class: "media-copy" }, [
                                  h("div", { class: "media-details" }, [
                                      h("h3", item.title),
                                      h(
                                          "button",
                                          {
                                              class: "channel-link",
                                              disabled: !item.channelId,
                                              onClick: () => emit("channel", item),
                                          },
                                          item.channelName || "YouTube",
                                      ),
                                      props.rich ? h("p", { class: "video-meta" }, formatVideoMeta(item)) : null,
                                  ]),
                                  h("div", { class: "card-menu" }, [
                                      h(
                                          "button",
                                          {
                                              class: "menu-trigger",
                                              "aria-label": `More actions for ${item.title}`,
                                              "aria-expanded": openMenu.value === item.id,
                                              onClick: event => {
                                                  event.stopPropagation();
                                                  openMenu.value = openMenu.value === item.id ? null : item.id;
                                              },
                                          },
                                          h(UiIcon, { name: "more" }),
                                      ),
                                      openMenu.value === item.id
                                          ? h(
                                                "div",
                                                { class: "action-menu", onClick: event => event.stopPropagation() },
                                                [
                                                    h("button", { onClick: event => action(event, "queue", item) }, [
                                                        h(UiIcon, { name: "queue" }),
                                                        "Add to queue",
                                                    ]),
                                                    h("button", { onClick: event => action(event, "download", item) }, [
                                                        h(UiIcon, { name: "download" }),
                                                        "Download to phone",
                                                    ]),
                                                ],
                                            )
                                          : null,
                                  ]),
                              ]),
                          ]),
                      ),
            );
    },
});

const view = ref("home");
const previousView = ref("home");
const query = ref(loadLastSearch());
const searchInput = ref(null);
const mode = ref(localStorage.getItem("kodiyt-remote:mode") || "youtube");
const richView = ref(localStorage.getItem("kodiyt-remote:youtube-view") === "rich");
const libraryType = ref("movies");
const requestSection = ref("movies");
const libraryItems = ref([]);
const libraryQuery = ref("");
const libraryFilter = ref("all");
const libraryLoading = ref(false);
const libraryError = ref("");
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
const searchResults = ref([]);
const searchedQuery = ref("");
const homeError = ref("");
const homeLoaded = ref(false);
const channel = ref({ items: [] });
const channelId = ref("");
const channelLoading = ref(false);
const detailId = ref("");
const offline = ref(false);
const status = ref(null);
const state = ref({
    queue: [],
    nowPlaying: null,
    sponsorSegments: [],
    playback: { paused: true, currentTime: 0, duration: 0, volume: 50 },
});
const scrubberPosition = ref(0);
const scrubbing = ref(false);
const volumePosition = ref(50);
const adjustingVolume = ref(false);
const kodiForm = ref({ address: "", username: "", password: "" });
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
// With Kodi the pad moves through its menus; the built-in player has no menus, so the
// same pad changes the volume and skips instead.
const padDirections = computed(() =>
    kodiRemote.value
        ? ["up", "right", "down", "left"].map(id => ({
              id,
              icon: `chevron-${id}`,
              label: id[0].toUpperCase() + id.slice(1),
              text: "",
          }))
        : [
              { id: "up", icon: "add", label: "Volume up", text: "" },
              { id: "right", icon: "skip", label: "Forward ten seconds", text: "10" },
              { id: "down", icon: "minus", label: "Volume down", text: "" },
              { id: "left", icon: "replay", label: "Back ten seconds", text: "10" },
          ],
);
async function loadPlayer() {
    try {
        playerInfo.value = await api.playerInfo();
    } catch {
        // Older servers have no player choice; the defaults describe them well enough.
    }
}
async function choosePlayer(player) {
    playerError.value = "";
    try {
        playerInfo.value = await api.setPlayer(player);
    } catch (error) {
        playerError.value = error.message;
    }
}
const settingsMessage = ref("");
const settingsError = ref(false);
const saving = ref(false);
const tmdbSettings = ref({ configured: false, managed: false, source: "none" });
const tmdbToken = ref("");
const tmdbBusy = ref(false);
const tmdbMessage = ref("");
const tmdbError = ref(false);
const toast = ref(null);
const discovering = ref(false);
const discoveryComplete = ref(false);
const discoveredDevices = ref([]);
const browserAuth = ref({ supported: true, ready: false });
const browserChecked = ref(false);
const importBrowsers = ref([]);
const accountBusy = ref(false);
const accountMessage = ref("");
const accountError = ref(false);
const watchContext = ref({ source: "", recommendations: [], comments: [], commentsDisabled: false });
const contextLoading = ref(false);
const contextError = ref("");
const commentsLoadingMore = ref(false);
let contextRequest = 0;
let toastTimer;
let socket;
let reconnectTimer;
let reconnectDelay = 1000;
let statusTimer;
let unmounted = false;
let nowPlayingSession;
let homeObserver;
let pendingVolume = null;
let volumeRequest = null;
let volumeInteraction = 0;
const progress = computed(() =>
    state.value.playback.duration ? Math.min(100, (scrubberPosition.value / state.value.playback.duration) * 100) : 0,
);
const activeSource = computed(() =>
    !state.value.nowPlaying
        ? null
        : state.value.nowPlaying.source ||
          (/^[\w-]{11}$/.test(String(state.value.nowPlaying.id || "")) ? "youtube" : "kodi"),
);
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
const filteredLibrary = computed(() => {
    const term = libraryQuery.value.trim().toLowerCase();
    return libraryItems.value.filter(item => {
        if (libraryFilter.value === "watched" && !item.watched) return false;
        if (libraryFilter.value === "unwatched" && item.watched) return false;
        return !term || [item.title, ...(item.genre || [])].join(" ").toLowerCase().includes(term);
    });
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

function formatTime(value) {
    const total = Math.max(0, Math.floor(Number(value) || 0));
    const hours = Math.floor(total / 3600);
    const minutes = Math.floor((total % 3600) / 60);
    const seconds = total % 60;
    return hours
        ? `${hours}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`
        : `${minutes}:${String(seconds).padStart(2, "0")}`;
}
function formatRuntime(seconds) {
    const minutes = Math.round((Number(seconds) || 0) / 60);
    return minutes >= 60 ? `${Math.floor(minutes / 60)}h ${minutes % 60}m` : `${minutes}m`;
}
function formatVideoMeta(item) {
    const parts = [];
    if (item.viewCount)
        parts.push(
            `${new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 }).format(item.viewCount)} views`,
        );
    if (item.publishedText) parts.push(formatPublished(item.publishedText));
    return parts.join(" · ");
}
function formatPublished(value) {
    const text = String(value);
    if (!/^\d{8}$/.test(text)) return text;
    const date = new Date(`${text.slice(0, 4)}-${text.slice(4, 6)}-${text.slice(6, 8)}T00:00:00`);
    const days = Math.max(0, Math.floor((Date.now() - date.getTime()) / 86400000));
    if (days < 1) return "Today";
    if (days < 30) return `${days} day${days === 1 ? "" : "s"} ago`;
    const months = Math.floor(days / 30);
    if (months < 12) return `${months} month${months === 1 ? "" : "s"} ago`;
    const years = Math.floor(months / 12);
    return `${years} year${years === 1 ? "" : "s"} ago`;
}
function toggleRichView() {
    richView.value = !richView.value;
    localStorage.setItem("kodiyt-remote:youtube-view", richView.value ? "rich" : "compact");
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
function loadLastSearch() {
    try {
        return sessionStorage.getItem("kodiyt-remote:last-search") ?? "";
    } catch {
        return "";
    }
}
function saveLastSearch(value) {
    try {
        sessionStorage.setItem("kodiyt-remote:last-search", value);
    } catch {
        /* Storage may be unavailable in private browsing. */
    }
}
function showToast(message, error = false) {
    toast.value = { message, error };
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast.value = null), 3200);
}
function applyState(value) {
    state.value = { ...state.value, ...value, playback: { ...state.value.playback, ...(value.playback ?? {}) } };
    if (!scrubbing.value) scrubberPosition.value = state.value.playback.currentTime || 0;
    if (!adjustingVolume.value) volumePosition.value = state.value.playback.volume ?? 50;
    nowPlayingSession?.sync();
}
async function refreshStatus() {
    status.value = await api.status();
    void loadPlayer();
    applyState(status.value);
    // A background refresh must not overwrite what is being typed in Settings.
    if (view.value !== "settings" || !kodiForm.value.address)
        kodiForm.value = {
            address: status.value.kodi?.address ?? "",
            username: status.value.kodi?.username ?? "",
            password: "",
        };
}
async function loadHome() {
    loading.value = true;
    homeLoaded.value = true;
    homeError.value = "";
    try {
        home.value = await api.home();
    } catch (error) {
        homeError.value = error.message;
        if (home.value.items.length) showToast(error.message, true);
    } finally {
        loading.value = false;
    }
}
async function loadMoreHome() {
    if (view.value !== "home" || loading.value || loadingMore.value || !home.value.nextPageToken) return;
    let pageLoaded = false;
    loadingMore.value = true;
    try {
        const page = await api.home(home.value.nextPageToken);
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
    const videoId = state.value.nowPlaying?.id;
    if (!videoId || (!force && watchContext.value.videoId === videoId)) return;
    const requestId = ++contextRequest;
    contextLoading.value = true;
    contextError.value = "";
    watchContext.value = { videoId, source: "", recommendations: [], comments: [], commentsDisabled: false };
    try {
        const result = await api.watchContext(videoId);
        if (requestId === contextRequest)
            watchContext.value = { videoId, ...result, comments: (result.comments ?? []).map(prepareComment) };
    } catch (error) {
        if (requestId === contextRequest) contextError.value = error.message;
    } finally {
        if (requestId === contextRequest) contextLoading.value = false;
    }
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
async function runSearch() {
    searchInput.value?.blur();
    const searchQuery = query.value.trim();
    if (!searchQuery) return;
    saveLastSearch(searchQuery);
    searching.value = true;
    try {
        searchResults.value = (await api.search(searchQuery)).items ?? [];
        searchedQuery.value = searchQuery;
    } catch (error) {
        showToast(error.message, true);
    } finally {
        searching.value = false;
    }
}
async function play(item) {
    try {
        showToast(`Playing “${item.title}”`);
        applyState(await api.play(item));
        navigate("queue");
    } catch (error) {
        showToast(error.message, true);
    }
}
async function enqueue(item) {
    try {
        applyState(await api.enqueue(item));
        showToast("Added to queue");
    } catch (error) {
        showToast(error.message, true);
    }
}
async function remove(item) {
    try {
        applyState(await api.removeQueueItem(item.queueId));
    } catch (error) {
        showToast(error.message, true);
    }
}
async function move(item, direction) {
    try {
        applyState(await api.moveQueueItem(item.queueId, direction));
    } catch (error) {
        showToast(error.message, true);
    }
}
async function control(payload) {
    try {
        await api.control(payload);
    } catch (error) {
        showToast(error.message, true);
    }
}
async function commitScrub() {
    const seconds = Math.min(
        Math.max(Number(scrubberPosition.value) || 0, 0),
        Number(state.value.playback.duration) || 0,
    );
    scrubbing.value = true;
    scrubberPosition.value = seconds;
    state.value.playback.currentTime = seconds;
    nowPlayingSession?.sync();
    await control({ action: "seek", seconds });
    scrubbing.value = false;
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
    window.scrollTo({ top: 0 });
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
    const focusSearch = next === "search" && view.value === "search";
    if (next === "settings" && view.value !== "settings") settingsReturn.value = view.value;
    if (["home", "search", "queue"].includes(next)) lastYoutubeView.value = next;
    view.value = next;
    if (focusSearch) nextTick(() => searchInput.value?.focus());
    if (next === "settings") void Promise.all([refreshBrowserAuth(), refreshTmdbSettings()]);
    if (next === "home" && !homeLoaded.value) void loadHome();
    window.scrollTo({ top: 0, behavior: "smooth" });
}
// --- addresses -------------------------------------------------------------
// Every page has its own address, so the browser's Back button and the phone's
// back gesture move through the app, and a reload stays on the same page.
const REQUEST_SECTIONS = ["movies", "tvshows", "activity"];
let applyingRoute = false;
let pagesVisited = 0;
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
    const [area, section, id] = hash
        .replace(/^#\/?/, "")
        .split("/")
        .map(part => {
            try {
                return decodeURIComponent(part);
            } catch {
                return part;
            }
        });
    applyingRoute = true;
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
    // The watcher below runs before this, so it sees the flag and adds no history entry.
    nextTick(() => (applyingRoute = false));
}
function onHistoryChange() {
    if (location.hash !== routeHash.value) applyRoute(location.hash);
}
/** Leaves a page the way the browser's Back button would, when there is a page to go back to. */
function goBack(fallback) {
    if (pagesVisited > 0) history.back();
    else navigate(fallback);
}
function rememberMode(next) {
    mode.value = next;
    localStorage.setItem("kodiyt-remote:mode", next);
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
function setMode(next) {
    // Tapping the tab you are already in goes to its first page.
    const reselected = mode.value === next && view.value !== "remote" && view.value !== "settings";
    rememberMode(next);
    if (next === "youtube") navigate(reselected ? "home" : lastYoutubeView.value);
    else if (next === "kodi") void openLibrary(libraryType.value);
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
async function loadKodiLibrary(force = false) {
    if (!force && libraryItems.value.length && libraryItems.value[0]?.type === libraryType.value) return;
    libraryLoading.value = true;
    libraryError.value = "";
    try {
        libraryItems.value = (await api.kodiLibrary(libraryType.value)).items;
    } catch (error) {
        libraryError.value = error.message;
    } finally {
        libraryLoading.value = false;
    }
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
    detailLoading.value = true;
    selectedItem.value = null;
    expandedSeasons.value = new Set();
    window.scrollTo({ top: 0 });
    try {
        const details = await api.kodiDetails(libraryType.value, id);
        if (detailId.value !== id || view.value !== "kodi-detail") return;
        selectedItem.value = details;
        await nextTick();
        const seasons = groupedSeasons.value;
        // Open the season being watched; a show with a single season is simply open.
        const current = seasons.length === 1 ? seasons[0].number : inferredCurrentSeason(seasons);
        expandedSeasons.value = current === null ? new Set() : new Set([current]);
    } catch (error) {
        if (detailId.value !== id) return;
        showToast(error.message, true);
        navigate("kodi-library");
    } finally {
        if (detailId.value === id) detailLoading.value = false;
    }
}
async function playKodiItem(item, resume = false) {
    try {
        await api.kodiPlay(item.type, item.id, resume);
        showToast(resume ? "Resuming" : "Playing");
        navigate("remote");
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
    } catch (error) {
        showToast(error.message, true);
    }
}
async function remote(action, value) {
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
        void tap(remoteKeys[event.key]);
    } else if (event.key === "Enter" && !onButton) {
        event.preventDefault();
        void (kodiRemote.value ? tap("select") : control({ action: "playpause" }));
    } else if (event.key === " " && !onButton) {
        event.preventDefault();
        void control({ action: "playpause" });
    } else if (event.key === "m") toggleMute();
}
async function testKodi() {
    saving.value = true;
    settingsMessage.value = "";
    try {
        await api.testKodi(kodiForm.value);
        settingsError.value = false;
        settingsMessage.value = "Kodi responded successfully.";
    } catch (error) {
        settingsError.value = true;
        settingsMessage.value = error.message;
    } finally {
        saving.value = false;
    }
}
async function saveKodi() {
    saving.value = true;
    settingsMessage.value = "";
    try {
        await api.saveKodi(kodiForm.value);
        settingsError.value = false;
        settingsMessage.value = "Kodi settings saved locally.";
        await refreshStatus();
    } catch (error) {
        settingsError.value = true;
        settingsMessage.value = error.message;
    } finally {
        saving.value = false;
    }
}
async function refreshTmdbSettings() {
    try {
        tmdbSettings.value = await api.tmdbSettings();
    } catch (error) {
        tmdbError.value = true;
        tmdbMessage.value = error.message;
    }
}
async function saveTmdb() {
    if (!tmdbToken.value) return;
    tmdbBusy.value = true;
    tmdbMessage.value = "";
    try {
        tmdbSettings.value = await api.saveTmdbSettings(tmdbToken.value);
        tmdbToken.value = "";
        tmdbError.value = false;
        tmdbMessage.value = "TMDB connected. Descriptions and artwork now come from TMDB.";
    } catch (error) {
        tmdbError.value = true;
        tmdbMessage.value = error.message;
    } finally {
        tmdbBusy.value = false;
    }
}
async function testTmdb() {
    tmdbBusy.value = true;
    tmdbMessage.value = "";
    try {
        tmdbSettings.value = await api.testTmdbSettings();
        tmdbError.value = false;
        tmdbMessage.value = "TMDB responded successfully.";
    } catch (error) {
        tmdbError.value = true;
        tmdbMessage.value = error.message;
    } finally {
        tmdbBusy.value = false;
    }
}
async function removeTmdb() {
    if (!window.confirm("Remove the saved TMDB token? Search keeps working with the built-in catalog.")) return;
    tmdbBusy.value = true;
    tmdbMessage.value = "";
    try {
        tmdbSettings.value = await api.removeTmdbSettings();
        tmdbToken.value = "";
        tmdbError.value = false;
        tmdbMessage.value = "TMDB token removed.";
    } catch (error) {
        tmdbError.value = true;
        tmdbMessage.value = error.message;
    } finally {
        tmdbBusy.value = false;
    }
}
async function discoverKodi() {
    discovering.value = true;
    discoveryComplete.value = false;
    settingsMessage.value = "";
    try {
        discoveredDevices.value = (await api.discoverKodi()).devices;
        discoveryComplete.value = true;
        if (discoveredDevices.value.length === 1) selectKodi(discoveredDevices.value[0]);
    } catch (error) {
        settingsError.value = true;
        settingsMessage.value = error.message;
    } finally {
        discovering.value = false;
    }
}
function selectKodi(device) {
    kodiForm.value.address = device.address;
    settingsError.value = false;
    settingsMessage.value = `${device.name || device.host} selected. Test the connection, then save it.`;
}
async function importAccount(browser) {
    accountBusy.value = true;
    accountError.value = false;
    accountMessage.value = `Reading your YouTube sign-in from ${browser.name}…`;
    try {
        await api.importAccount(browser.id);
        accountMessage.value = "YouTube connected. Videos now load as your account.";
        await Promise.all([refreshStatus(), loadHome(), refreshBrowserAuth()]);
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
async function refreshBrowserAuth() {
    api.accountImportOptions()
        .then(options => (importBrowsers.value = options.browsers ?? []))
        .catch(() => {});
    try {
        browserAuth.value = await api.browserAuth();
        browserChecked.value = true;
    } catch (error) {
        browserChecked.value = true;
        browserAuth.value = { supported: false, ready: false };
        accountError.value = true;
        accountMessage.value = error.message;
    }
}
async function startAccountBrowser() {
    accountBusy.value = true;
    accountMessage.value = "";
    try {
        await api.startBrowserAuth();
        accountError.value = false;
        accountMessage.value = "Chrome is opening on the KodiYT-Remote computer.";
        await new Promise(resolve => setTimeout(resolve, 900));
        await refreshBrowserAuth();
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
async function completeAccountBrowser() {
    accountBusy.value = true;
    accountMessage.value = "";
    try {
        await api.completeBrowserAuth();
        accountError.value = false;
        accountMessage.value = "YouTube connected. Your personalized Home feed is ready.";
        await Promise.all([refreshStatus(), loadHome(), refreshBrowserAuth(), refreshTmdbSettings()]);
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
async function stopAccountBrowser() {
    accountBusy.value = true;
    try {
        await api.stopBrowserAuth();
        await refreshBrowserAuth();
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
async function disconnectAccount() {
    accountBusy.value = true;
    accountMessage.value = "";
    try {
        await api.disconnectYouTube();
        accountError.value = false;
        accountMessage.value = "YouTube disconnected and the imported session was removed.";
        await Promise.all([refreshStatus(), loadHome(), refreshBrowserAuth()]);
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
function connectEvents() {
    clearTimeout(reconnectTimer);
    if (unmounted) return;
    const protocol = location.protocol === "https:" ? "wss:" : "ws:";
    const current = new WebSocket(`${protocol}//${location.host}/api/events`);
    socket = current;
    current.onopen = () => {
        reconnectDelay = 1000;
        // Whatever changed while the connection was down arrives with a fresh status.
        if (offline.value || !status.value) void refreshStatus().catch(() => {});
        offline.value = false;
    };
    current.onmessage = event => {
        let message;
        try {
            message = JSON.parse(event.data);
        } catch {
            return;
        }
        if (message.type === "playback") applyState({ playback: message.payload });
        else if (message.payload) applyState(message.payload);
    };
    current.onclose = () => {
        if (unmounted || socket !== current) return;
        offline.value = true;
        reconnectTimer = setTimeout(connectEvents, reconnectDelay);
        reconnectDelay = Math.min(reconnectDelay * 1.6, 10000);
    };
}
// Phones suspend the connection while the page is in the background.
function onVisibilityChange() {
    if (document.hidden) return;
    if (!socket || socket.readyState > WebSocket.OPEN) connectEvents();
    else void refreshStatus().catch(() => {});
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
watch(
    () => state.value.nowPlaying?.id,
    () => void loadWatchContext(),
);
watch(routeHash, hash => {
    if (applyingRoute || location.hash === hash) return;
    history.pushState(null, "", hash);
    pagesVisited += 1;
});
watch(
    () => [state.value.nowPlaying?.title, state.value.playback.paused],
    ([title, paused]) => (document.title = title ? `${paused ? "❚❚" : "▶"} ${title} · KodiYT` : "KodiYT-Remote"),
);
onMounted(async () => {
    window.addEventListener("keydown", onRemoteKey);
    window.addEventListener("popstate", onHistoryChange);
    document.addEventListener("visibilitychange", onVisibilityChange);
    nowPlayingSession = createNowPlayingSession({
        getMedia: () => ({ ...state.value.nowPlaying, ...state.value.playback }),
        control,
    });
    // Open the page in the address; without one, the section used last.
    if (location.hash.length > 2) applyRoute(location.hash);
    else {
        applyingRoute = true;
        if (mode.value === "kodi") void openLibrary(libraryType.value);
        else if (mode.value === "requests") openRequests(requestSection.value);
        else navigate("home");
        await nextTick();
        applyingRoute = false;
        history.replaceState(null, "", routeHash.value);
    }
    connectEvents();
    statusTimer = setInterval(() => {
        if (!document.hidden && !offline.value) void refreshStatus().catch(() => {});
    }, 20000);
    try {
        await Promise.all([refreshStatus(), refreshBrowserAuth()]);
    } catch {
        // The banner says the app is unreachable; the connection keeps retrying.
        offline.value = true;
    }
});
onUnmounted(() => {
    unmounted = true;
    window.removeEventListener("keydown", onRemoteKey);
    window.removeEventListener("popstate", onHistoryChange);
    document.removeEventListener("visibilitychange", onVisibilityChange);
    stopRepeat();
    clearTimeout(reconnectTimer);
    clearInterval(statusTimer);
    socket?.close();
    homeObserver?.disconnect();
    nowPlayingSession?.destroy();
    clearTimeout(toastTimer);
});
</script>
