// Older builds split preferences between the remote and the requests UI.
const previousKeys = {
    mode: "kodiyt-remote:mode",
    "youtube-view": "kodiyt-remote:youtube-view",
    "recent-youtube": "kodiyt-remote:recent-youtube",
    "quality-profile": "kodiyt:quality-profile",
    "cleared-media-requests": "kodiyt:cleared-media-requests",
};

export function readPreference(key) {
    try {
        const current = localStorage.getItem("lichtsaal:" + key);
        if (current != null) return current;
        const previous = localStorage.getItem(previousKeys[key]);
        if (previous != null) writePreference(key, previous);
        return previous;
    } catch {
        return null;
    }
}

export function writePreference(key, value) {
    try {
        localStorage.setItem("lichtsaal:" + key, value);
    } catch {
        // Storage can be read-only or disabled in private browsing.
    }
}
