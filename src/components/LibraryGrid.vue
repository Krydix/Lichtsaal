<template>
    <div v-if="showShelves" class="shelves">
        <section v-for="row in shelves" :key="row.title">
            <h2>{{ row.title }}</h2>
            <div class="rail">
                <button
                    v-for="({ item, episode }, index) in row.entries"
                    :key="item.id"
                    :data-tv-index="index"
                    :data-tv-row="row.title"
                    class="feature"
                    @click="
                        row.recent && !episode
                            ? emit('open', item)
                            : emit('play', episode || item, Boolean((episode || item).progress))
                    "
                >
                    <img v-if="item.fanart || item.poster" :src="item.fanart || item.poster" alt="" loading="lazy" />
                    <UiIcon v-else name="film" />
                    <span
                        ><strong>{{ item.title }}</strong>
                        <small v-if="episode">S{{ episode.season }} E{{ episode.episode }} · {{ episode.title }}</small>
                        <small v-if="(episode || item).progress && (episode || item).resume?.total"
                            >{{ remaining(episode || item) }} left</small
                        >
                    </span>
                    <i :style="{ width: ((episode || item).progress || 0) * 100 + '%' }" />
                </button>
            </div>
        </section>
        <h2 v-if="shelves.length">All titles</h2>
    </div>
    <div class="poster-grid">
        <button
            v-for="(item, index) in items"
            :key="item.id"
            :data-tv-index="index"
            class="poster-card"
            @click="emit('open', item)"
        >
            <span class="poster-art"
                ><img v-if="item.poster" :src="item.poster" alt="" loading="lazy" /><span v-else
                    ><UiIcon name="film" /></span
                ><i v-if="item.watched"><UiIcon name="check" /></i
                ><b v-if="item.progress" :style="{ width: item.progress * 100 + '%' }" /></span
            ><strong>{{ item.title }}</strong
            ><small v-if="item.offline">Offline</small
            ><small v-else>{{ item.year || (item.episode ? `${item.episode} episodes` : "") }}</small>
        </button>
    </div>
</template>
<script setup>
import { computed } from "vue";
import UiIcon from "./UiIcon.js";
import { formatRuntime } from "../format.js";
const props = defineProps({ items: { type: Array, required: true }, showShelves: Boolean });
const emit = defineEmits(["play", "open"]);
const remaining = item => formatRuntime(Math.max(60, item.resume.total - item.resume.position));
const shelves = computed(() => {
    const time = (item, key, kodi) => item[key] || (item[kodi] && Date.parse(item[kodi].replace(" ", "T")) / 1000) || 0;
    const active = [],
        recent = [];
    for (const item of props.items) {
        if (item.offline) continue;
        if (item.nextEpisode || item.progress)
            active.push({ item, episode: item.nextEpisode, time: time(item, "lastPlayed", "lastplayed") });
        const added = time(item, "addedAt", "dateadded");
        if (added) recent.push({ item, episode: item.recentEpisode, time: added });
    }
    active.sort((a, b) => b.time - a.time);
    recent.sort((a, b) => b.time - a.time);
    return [
        {
            title: "Continue watching",
            entries: active.filter(({ item, episode }) => (episode || item).progress > 0).slice(0, 12),
        },
        { title: "Next episode", entries: active.filter(({ episode }) => episode && !episode.progress).slice(0, 12) },
        {
            title: "Recently added",
            recent: true,
            entries: recent.slice(0, 10),
        },
    ].filter(row => row.entries.length);
});
defineExpose({ shelves });
</script>
<style scoped>
h2 {
    font-size: 19px;
    letter-spacing: -0.03em;
    margin: 16px 0;
}
.rail {
    display: flex;
    overflow-x: auto;
    gap: 14px;
    scroll-snap-type: x proximity;
    scrollbar-width: none;
    padding-bottom: 8px;
}
.feature {
    scroll-snap-align: start;
    position: relative;
    isolation: isolate;
    overflow: hidden;
    flex: 0 0 min(76vw, 290px);
    aspect-ratio: 16/9;
    border: 1px solid var(--line);
    border-radius: 16px;
    background: var(--surface-2);
    display: flex;
    align-items: end;
    text-align: left;
    padding: 14px;
    cursor: pointer;
}
.feature img,
.feature:after {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
    z-index: -2;
}
.feature:after {
    content: "";
    z-index: -1;
    background: linear-gradient(transparent, #090b10eb);
}
.feature span {
    display: grid;
    gap: 4px;
    min-width: 0;
}
.feature strong,
.feature small {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}
.feature small {
    color: #d2d6dc;
}
.feature i {
    position: absolute;
    bottom: 0;
    left: 0;
    height: 4px;
    background: var(--accent);
}
.poster-card {
    content-visibility: auto;
    contain-intrinsic-size: auto 270px;
}
</style>
