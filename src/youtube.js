// Treat links as identifiers only. No user-provided URL is fetched by the gateway.
function timestamp(value) {
    if (!value) return;
    const units = value.match(/^(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s?)?$/i);
    const clock = value.match(/^(?:(\d+):)?(\d{1,2}):(\d{2})$/);
    const parts = units || clock;
    if (!parts) return;
    const seconds = (Number(parts[1]) || 0) * 3600 + (Number(parts[2]) || 0) * 60 + (Number(parts[3]) || 0);
    if (seconds <= 604800) return seconds;
}

export function youtubeLink(text) {
    let url;
    try {
        url = new URL(/^https?:\/\//i.test(text) ? text : "https://" + text);
    } catch {
        return;
    }
    const host = url.hostname.replace(/^www\./, "");
    if (url.username || url.password || url.port) return;
    const [path, part] = url.pathname.slice(1).split("/");
    let id;
    if (host === "youtu.be") id = path;
    else if (["youtube.com", "m.youtube.com", "music.youtube.com", "youtube-nocookie.com"].includes(host)) {
        if (path === "watch") id = url.searchParams.get("v");
        else if (["shorts", "live", "embed"].includes(path)) id = part;
        else if (path === "channel" && /^UC[\w-]{22}$/.test(part)) return { channelId: part };
        else if (/^@[\w.-]{3,64}$/.test(path)) return { channelId: path.slice(1) };
    }
    if (!/^[\w-]{11}$/.test(id ?? "")) return;
    const start = timestamp(
        url.searchParams.get("t") ?? url.searchParams.get("start") ?? new URLSearchParams(url.hash.slice(1)).get("t"),
    );
    return start == null ? { id } : { id, start };
}

export const looksLikeLink = text => /:\/\/|(?:^|\s)(?:[\w-]+\.)+[a-z]{2,}\//i.test(text);

const historyKey = "kodiyt-remote:recent-youtube";
export function recentQueries() {
    try {
        const items = JSON.parse(localStorage.getItem(historyKey));
        if (Array.isArray(items)) return items.filter(s => typeof s === "string" && !looksLikeLink(s)).slice(0, 5);
    } catch {
        /* Private browsing can disable storage. */
    }
    return [];
}
export function rememberQuery(text) {
    const items = recentQueries().filter(s => s.toLowerCase() !== text.toLowerCase());
    try {
        localStorage.setItem(historyKey, JSON.stringify([text, ...items].slice(0, 5)));
    } catch {
        /* Search still works with storage disabled. */
    }
}
