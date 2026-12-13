import { ref, computed, onScopeDispose } from "vue";
import { request, type Item } from "../http.ts";
export function useLibrary() {
    const libraryType = ref<"movies" | "tvshows">("movies");
    const libraryItems = ref<Item[]>([]),
        libraryQuery = ref(""),
        libraryFilter = ref("all");
    const libraryLoading = ref(false),
        libraryError = ref("");
    let pending: AbortController | undefined,
        loaded = "",
        expires = 0;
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
        expires = 0;
        loaded = "";
        libraryItems.value = [];
        libraryLoading.value = false;
    }
    async function loadKodiLibrary(force = false) {
        const kind = libraryType.value;
        pending?.abort();
        if (!force && loaded === kind && Date.now() < expires) {
            libraryLoading.value = false;
            libraryError.value = "";
            return;
        }
        const { signal } = (pending = new AbortController());
        libraryLoading.value = kind !== loaded;
        libraryError.value = "";
        try {
            const data = await request<{ items: Item[] }>(`/api/kodi/library/${kind}`, { signal });
            if (signal.aborted || libraryType.value !== kind) return;
            libraryItems.value = data.items;
            loaded = kind;
            expires = Date.now() + 10000;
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
