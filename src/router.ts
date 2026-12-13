import { nextTick, onMounted, onUnmounted, watch, type ComputedRef } from "vue";

export function parseRoute(hash: string) {
    const [area, section, id] = hash
        .replace(/^#\/?/, "")
        .split("/")
        .map(part => {
            try {
                return decodeURIComponent(part);
            } catch {
                return "";
            }
        });
    return { area, section, id };
}

// Each entry owns its scroll offset, even when the same tab occurs twice.
export function useHistory(hash: ComputedRef<string>, apply: (hash: string) => void, home: () => void) {
    let navigating = true,
        epoch = 0;
    const previous = history.scrollRestoration;
    const offsets = new Map<number, number>();
    const sectionOffsets = new Map<string, number>();
    let index = 0;
    let resumeSection: string | undefined;
    let resize: ResizeObserver | undefined;
    let timeout: number | undefined;
    function save() {
        offsets.set(index, window.scrollY);
        if (/^#\/(youtube|library|requests)(\/[^/]+)?$/.test(location.hash))
            sectionOffsets.set(location.hash, window.scrollY);
    }
    function remember() {
        if (!navigating) save();
    }
    function stopResize() {
        resize?.disconnect();
        resize = undefined;
        clearTimeout(timeout);
    }
    async function scrollAfterRender(top: number) {
        const token = ++epoch;
        stopResize();
        await nextTick();
        if (token !== epoch) return;
        navigating = false;
        window.scrollTo({ top, behavior: "instant" });
        if (top > window.scrollY + 1 && typeof ResizeObserver !== "undefined") {
            resize = new ResizeObserver(() => {
                if (epoch !== token) return;
                if (window.scrollY >= top - 1) return stopResize();
                window.scrollTo({ top, behavior: "instant" });
            });
            resize.observe(document.body);
            timeout = window.setTimeout(stopResize, 1600);
        }
    }
    function restore() {
        navigating = true;
        index = history.state?.remoteIndex ?? 0;
        apply(location.hash);
        void scrollAfterRender(offsets.get(index) ?? 0);
    }
    // A bottom-tab tap resumes its list. Opening the queue after Play or
    // drilling into a title still starts at the top.
    function switchTab(select: () => void) {
        const before = hash.value;
        select();
        resumeSection = hash.value !== before ? hash.value : undefined;
    }
    watch(hash, next => {
        if (navigating || location.hash === next) return;
        save();
        const top = next === resumeSection ? (sectionOffsets.get(next) ?? 0) : 0;
        resumeSection = undefined;
        history.pushState({ remoteIndex: ++index }, "", next);
        offsets.set(index, top);
        void scrollAfterRender(top);
    });
    onMounted(async () => {
        history.scrollRestoration = "manual";
        window.addEventListener("popstate", restore);
        window.addEventListener("scroll", remember, { passive: true });
        if (location.hash.length > 2) apply(location.hash);
        else home();
        await nextTick();
        history.replaceState({ remoteIndex: index }, "", hash.value);
        navigating = false;
    });
    onUnmounted(() => {
        epoch++;
        stopResize();
        history.scrollRestoration = previous;
        window.removeEventListener("popstate", restore);
        window.removeEventListener("scroll", remember);
    });
    return { switchTab, back: (fallback: () => void) => (index > 0 ? history.back() : fallback()) };
}
