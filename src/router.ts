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
    let index = 0;
    function save() {
        offsets.set(index, window.scrollY);
    }
    function remember() {
        if (!navigating) save();
    }
    async function restore() {
        const token = ++epoch;
        navigating = true;
        index = history.state?.remoteIndex ?? 0;
        apply(location.hash);
        await nextTick();
        if (token !== epoch) return;
        navigating = false;
        const top = offsets.get(index) ?? 0;
        window.scrollTo({ top, behavior: "instant" });
        if (top > window.scrollY + 1) {
            const resize = new ResizeObserver(() => {
                if (epoch !== token || window.scrollY >= top - 1) return resize.disconnect();
                window.scrollTo({ top, behavior: "instant" });
            });
            resize.observe(document.body);
            window.setTimeout(() => resize.disconnect(), 1600);
        }
    }
    watch(hash, next => {
        if (navigating || location.hash === next) return;
        epoch++;
        save();
        history.pushState({ remoteIndex: ++index }, "", next);
        window.scrollTo({ top: 0, behavior: "instant" });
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
        history.scrollRestoration = previous;
        window.removeEventListener("popstate", restore);
        window.removeEventListener("scroll", remember);
    });
    return (fallback: () => void) => (index > 0 ? history.back() : fallback());
}
