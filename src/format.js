export function formatTime(value) {
    const total = Math.max(0, Math.floor(Number(value) || 0));
    const hours = Math.floor(total / 3600);
    const minutes = Math.floor((total % 3600) / 60);
    const seconds = total % 60;
    return hours
        ? `${hours}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`
        : `${minutes}:${String(seconds).padStart(2, "0")}`;
}
export function formatRuntime(seconds) {
    const minutes = Math.round((Number(seconds) || 0) / 60);
    return minutes >= 60 ? `${Math.floor(minutes / 60)}h ${minutes % 60}m` : `${minutes}m`;
}
const compactViews = new Intl.NumberFormat(undefined, { notation: "compact", maximumFractionDigits: 1 });
export function formatVideoMeta(item) {
    const parts = [];
    const views = item.viewCount;
    if (Number.isFinite(views) && views > 0) parts.push(views === 1 ? "1 view" : `${compactViews.format(views)} views`);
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
