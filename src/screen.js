import { formatTime, formatRuntime } from "./format.js";

// Only display fields leave the remote. Never serialize the selected object,
// which may also contain paths, player commands or request internals.
const clip = (value, limit) =>
    Array.from(String(value || ""))
        .slice(0, limit)
        .join("");
export function card(item, extra = "") {
    const meta = [
        item.year,
        item.channelName,
        item.duration ? formatTime(item.duration) : "",
        item.runtime ? formatRuntime(item.runtime) : "",
        item.runtimeMinutes ? formatRuntime(item.runtimeMinutes * 60) : "",
        item.genre?.join?.(" · "),
        item.genres?.map?.(g => g.name || g).join(" · "),
        item.inLibrary ? "Available" : item.requestId ? "Requested" : "",
        extra,
    ].filter(Boolean);
    const art = item.poster || item.posterUrl || item.thumbnail || item.stillUrl || item.fanart || "";
    return {
        title: clip(item.title || item.name, 240),
        meta: clip(meta.join(" · "), 180),
        description: clip(item.overview || item.plot || item.description, 550),
        art: typeof art === "string" && art.length <= 2048 ? art : "",
    };
}

export function browse(section, items, index = 0, wide = false, describe = item => card(item)) {
    const start = index >= 0 && index < items.length ? index : 0;
    const count = wide ? 5 : 8;
    const cards = items.slice(start, start + count);
    // Keep the focused title first and fill the rail when close to the end.
    if (cards.length < count) cards.push(...items.slice(Math.max(0, start - count + cards.length), start));
    return { section: clip(section, 60), wide, cards: cards.map(describe) };
}

export function details(section, item, episodes, anchor) {
    if (!item) return { section: "Loading details…" };
    const first = anchor.row === "episodes" ? anchor.index : 0;
    return {
        section,
        detail: true,
        cards: [
            card(item),
            ...episodes.slice(first, first + 4).map(e => ({
                ...card(e),
                title: clip(`E${e.episode ?? e.number}  ${e.title || e.name || ""}`, 240),
            })),
        ],
    };
}

// Sample a handful of points, never a layout read per title in a large grid.
export function screenAnchor() {
    for (const y of [0.4, 0.56, 0.26, 0.7]) {
        for (const x of [0.28, 0.18, 0.5, 0.72]) {
            const node = document
                .elementFromPoint?.(window.innerWidth * x, window.innerHeight * y)
                ?.closest("[data-tv-index]");
            if (node)
                return {
                    index: Number(node.dataset.tvIndex),
                    season: Number(node.dataset.tvSeason),
                    row: node.dataset.tvRow || "",
                };
        }
    }
    return { index: 0, row: "" };
}
