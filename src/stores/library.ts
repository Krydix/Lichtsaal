import { ref, computed, onScopeDispose, reactive } from "vue";
import { request, type Item } from "../http.ts";

function newSection() {
    return { items: [] as Item[], query: "", filter: "all", expires: 0 };
}

export function useLibrary() {
    const libraryType = ref<"movies" | "tvshows">("movies");
    const sections = reactive({ movies: newSection(), tvshows: newSection() });
    const section = computed(() => sections[libraryType.value]);
    const libraryItems = computed(() => section.value.items);
    const libraryQuery = computed({
        get: () => section.value.query,
        set: (query: string) => {
            section.value.query = query;
        },
    });
    const libraryFilter = computed({
        get: () => section.value.filter,
        set: (filter: string) => {
            section.value.filter = filter;
        },
    });
    const libraryLoading = ref(false),
        libraryError = ref("");
    let pending: AbortController | undefined;
    const filteredLibrary = computed(() => {
        const term = libraryQuery.value.trim().toLowerCase();
        return libraryItems.value.filter(
            item =>
                (libraryFilter.value === "all" || item.watched === (libraryFilter.value === "watched")) &&
                (!term || [item.title, ...(item.genre ?? [])].join(" ").toLowerCase().includes(term)),
        );
    });
    function invalidate() {
        pending?.abort();
        for (const data of Object.values(sections)) {
            data.expires = 0;
            data.items = [];
        }
        libraryLoading.value = false;
    }
    async function loadKodiLibrary(force = false) {
        const kind = libraryType.value;
        const data = sections[kind];
        pending?.abort();
        libraryError.value = "";
        if (!force && Date.now() < data.expires) {
            libraryLoading.value = false;
            return;
        }
        const { signal } = (pending = new AbortController());
        libraryLoading.value = !data.expires;
        try {
            const response = await request<{ items: Item[] }>(`/api/kodi/library/${kind}`, { signal });
            if (signal.aborted || libraryType.value !== kind) return;
            data.items = response.items;
            data.expires = Date.now() + 10000;
        } catch (e) {
            if (!signal.aborted) libraryError.value = (e as Error).message;
        } finally {
            if (!signal.aborted) libraryLoading.value = false;
        }
    }
    onScopeDispose(() => pending?.abort());
    return {
        libraryType,
        libraryItems,
        libraryQuery,
        libraryFilter,
        libraryLoading,
        libraryError,
        filteredLibrary,
        loadKodiLibrary,
        invalidate,
    };
}
