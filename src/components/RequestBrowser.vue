<template>
    <section class="page request-browser">
        <div class="page-heading library-heading">
            <div>
                <p class="eyebrow">Request something new</p>
                <h1>{{ title }}</h1>
            </div>
            <div v-if="section !== 'activity'" class="library-tools request-tools">
                <input
                    v-model="query"
                    :aria-label="`Search requestable ${title.toLowerCase()}`"
                    :placeholder="`Search ${title.toLowerCase()}`"
                />
                <select v-model="sort" aria-label="Sort catalog">
                    <option value="popular">Popular</option>
                    <option value="recent">Recently released</option>
                    <option value="rating">Top rated</option>
                </select>
            </div>
        </div>

        <div class="empty-state request-empty">
            <span class="request-empty-icon" aria-hidden="true">{{ section === "activity" ? "↧" : "⌕" }}</span>
            <h2>{{ emptyTitle }}</h2>
            <p>{{ emptyMessage }}</p>
            <span class="request-status">Catalog backend coming next</span>
        </div>
    </section>
</template>

<script setup>
import { computed, ref, watch } from "vue";

const props = defineProps({
    section: {
        type: String,
        default: "movies",
        validator: value => ["movies", "tvshows", "activity"].includes(value),
    },
});

const query = ref("");
const sort = ref("popular");

const title = computed(() => {
    if (props.section === "tvshows") return "TV Shows";
    if (props.section === "activity") return "Activity";
    return "Movies";
});
const emptyTitle = computed(() =>
    props.section === "activity" ? "No requests yet" : `Your ${title.value.toLowerCase()} catalog is ready to connect`,
);
const emptyMessage = computed(() =>
    props.section === "activity"
        ? "Requested, downloading, and recently available media will appear here."
        : "Search and discovery results will use the same familiar poster layout as your Kodi library.",
);

watch(
    () => props.section,
    () => {
        query.value = "";
    },
);
</script>
