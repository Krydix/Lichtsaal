import { ref, onMounted, onUnmounted } from "vue";
import type { Snapshot } from "../http.ts";
import { checkForNewRemote } from "./freshness.ts";
export function useConnection(apply: (s: Partial<Snapshot>) => void, refresh: () => Promise<void>) {
    const offline = ref(false);
    let socket: WebSocket | undefined,
        reconnect: number | undefined,
        status: number | undefined,
        delay = 1000,
        closed = false;
    function sync() {
        if (!closed && !document.hidden)
            void refresh().catch(() => {
                if (!closed) offline.value = true;
            });
    }
    function connect() {
        clearTimeout(reconnect);
        if (closed) return;
        const url = new URL("/api/events", location.href);
        url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
        const current = (socket = new WebSocket(url));
        current.onopen = () => {
            delay = 1000;
            if (offline.value) {
                // The app went away and came back: it may have been updated.
                checkForNewRemote();
                sync();
            }
            offline.value = false;
        };
        current.onmessage = event => {
            if (current !== socket || closed) return;
            try {
                const { type, payload } = JSON.parse(event.data);
                if (payload) apply(type === "playback" ? { playback: payload } : payload);
            } catch {
                /* Ignore incomplete updates. */
            }
        };
        current.onclose = () => {
            if (closed || current !== socket) return;
            offline.value = true;
            reconnect = window.setTimeout(connect, delay);
            delay = Math.min(delay * 1.6, 10000);
        };
    }
    function resume() {
        if (document.hidden) return;
        if (!socket || socket.readyState > WebSocket.OPEN) connect();
        sync();
    }
    onMounted(() => {
        connect();
        document.addEventListener("visibilitychange", resume);
        status = window.setInterval(sync, 20000);
    });
    onUnmounted(() => {
        closed = true;
        document.removeEventListener("visibilitychange", resume);
        clearInterval(status);
        clearTimeout(reconnect);
        socket?.close();
    });
    return offline;
}
