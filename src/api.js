import { request } from "./http.ts";

export const api = {
    downloadUrl: video =>
        `/api/catalog/download/${encodeURIComponent(video.id)}.mp4?title=${encodeURIComponent(video.title || "video")}`,
    status: () => request("/api/status"),
    home: continuation =>
        request(`/api/catalog/home${continuation ? `?continuation=${encodeURIComponent(continuation)}` : ""}`),
    suggest: (term, signal) => request(`/api/catalog/suggestions?q=${encodeURIComponent(term)}`, { signal }),
    video: id => request(`/api/catalog/video/${encodeURIComponent(id)}`),
    search: (query, offset) =>
        request(`/api/catalog/search?q=${encodeURIComponent(query)}` + (offset ? "&offset=" + offset : "")),
    channel: (id, offset) =>
        request(`/api/catalog/channel/${encodeURIComponent(id)}` + (offset ? "?offset=" + offset : "")),
    watchContext: id => request(`/api/catalog/watch/${encodeURIComponent(id)}`),
    watchContextContinuation: (id, continuation, replies = false) =>
        request(`/api/catalog/watch/${encodeURIComponent(id)}/continuation`, {
            method: "POST",
            body: JSON.stringify({ continuation, replies }),
        }),
    activity: signal => request("/api/media/v1/activity", { signal }),
    play: video => request("/api/playback/play", { method: "POST", body: JSON.stringify(video) }),
    control: payload => request("/api/playback/control", { method: "POST", body: JSON.stringify(payload) }),
    kodiDetails: (type, id) => request(`/api/kodi/library/${type}/${id}`),
    kodiPlay: (type, id, resume = false) =>
        request("/api/kodi/play", { method: "POST", body: JSON.stringify({ type, id, resume }) }),
    kodiWatched: (type, id, watched) =>
        request("/api/kodi/watched", { method: "POST", body: JSON.stringify({ type, id, watched }) }),
    kodiInput: (action, value) =>
        request("/api/kodi/input", { method: "POST", body: JSON.stringify({ action, value }) }),
    playerInfo: () => request("/api/player"),
    setPlayer: player => request("/api/player", { method: "PUT", body: JSON.stringify({ player }) }),
    saveKodi: config => request("/api/settings/kodi", { method: "PUT", body: JSON.stringify(config) }),
    testKodi: config => request("/api/settings/kodi/test", { method: "POST", body: JSON.stringify(config) }),
    discoverKodi: () => request("/api/devices/discover"),
    mediaCatalog: (query, type = "movie", signal) =>
        request(`/api/media/v1/catalog/search?q=${encodeURIComponent(query)}&type=${encodeURIComponent(type)}`, {
            signal,
        }),
    discoverMedia: (type = "movie", limit = 24, signal) =>
        request(`/api/media/v1/catalog/discover?type=${encodeURIComponent(type)}&limit=${encodeURIComponent(limit)}`, {
            signal,
        }),
    mediaDetails: (type, id) => request(`/api/media/v1/catalog/${encodeURIComponent(type)}/${encodeURIComponent(id)}`),
    mediaSeason: (id, season) =>
        request(`/api/media/v1/catalog/tv/${encodeURIComponent(id)}/seasons/${encodeURIComponent(season)}`),
    mediaRequest: id => request(`/api/media/v1/requests/${encodeURIComponent(id)}`),
    createMediaRequest: (payload, idempotencyKey = "") =>
        request("/api/media/v1/requests", {
            method: "POST",
            headers: idempotencyKey ? { "Idempotency-Key": idempotencyKey } : {},
            body: JSON.stringify(payload),
        }),
    followRelease: payload =>
        request("/api/media/v1/requests/monitors", { method: "POST", body: JSON.stringify(payload) }),
    stopMonitor: id => request(`/api/media/v1/requests/monitors/${encodeURIComponent(id)}`, { method: "DELETE" }),
    checkMonitor: (id, upgrades) =>
        request(
            `/api/media/v1/requests/monitors/${encodeURIComponent(id)}/check${upgrades === undefined ? "" : "?upgrades=" + upgrades}`,
            { method: "POST" },
        ),
    watchStatus: signal => request("/api/media/v1/watch", { signal }),
    watchMediaRequest: id => request(`/api/media/v1/requests/${encodeURIComponent(id)}/watch`, { method: "POST" }),
    watchPlayNow: () => request("/api/media/v1/watch/play", { method: "POST" }),
    stopWatching: () => request("/api/media/v1/watch", { method: "DELETE" }),
    cancelMediaRequest: id => request(`/api/media/v1/requests/${encodeURIComponent(id)}`, { method: "DELETE" }),
    retryMediaRequest: id => request(`/api/media/v1/requests/${encodeURIComponent(id)}/retry`, { method: "POST" }),
    searchMediaReleases: id =>
        request(`/api/media/v1/requests/${encodeURIComponent(id)}/releases/search`, { method: "POST" }),
    latestMediaReleases: id => request(`/api/media/v1/requests/${encodeURIComponent(id)}/releases`),
    selectMediaRelease: (requestId, candidateId) =>
        request(
            `/api/media/v1/requests/${encodeURIComponent(requestId)}/releases/${encodeURIComponent(candidateId)}/select`,
            { method: "POST" },
        ),
    mediaJob: id => request(`/api/media/v1/jobs/${encodeURIComponent(id)}`),
    mediaDownload: id => request(`/api/media/v1/downloads/${encodeURIComponent(id)}`),
    mediaImport: id => request(`/api/media/v1/imports/${encodeURIComponent(id)}`),
    tmdbSettings: () => request("/api/media/v1/settings/tmdb"),
    saveTmdbSettings: token =>
        request("/api/media/v1/settings/tmdb", { method: "PUT", body: JSON.stringify({ token }) }),
    testTmdbSettings: () => request("/api/media/v1/settings/tmdb/test", { method: "POST" }),
    removeTmdbSettings: () => request("/api/media/v1/settings/tmdb", { method: "DELETE" }),
    vpnStatus: () => request("/api/vpn/status"),
    saveVpnConfig: payload => request("/api/vpn/config", { method: "PUT", body: JSON.stringify(payload) }),
    removeVpnConfig: () => request("/api/vpn/config", { method: "DELETE" }),
    reconnectVpn: () => request("/api/vpn/reconnect", { method: "POST" }),
    downloadSettings: () => request("/api/media/v1/settings/downloads"),
    saveDownloadSettings: settings =>
        request("/api/media/v1/settings/downloads", { method: "PUT", body: JSON.stringify(settings) }),
    mediaIndexers: () => request("/api/media/v1/settings/indexers"),
    setBuiltinIndexer: (id, enabled) =>
        request(`/api/media/v1/settings/indexers/builtin/${encodeURIComponent(id)}`, {
            method: "PUT",
            body: JSON.stringify({ enabled }),
        }),
    createMediaIndexer: payload =>
        request("/api/media/v1/settings/indexers", { method: "POST", body: JSON.stringify(payload) }),
    updateMediaIndexer: (id, payload) =>
        request(`/api/media/v1/settings/indexers/${encodeURIComponent(id)}`, {
            method: "PUT",
            body: JSON.stringify(payload),
        }),
    testMediaIndexer: id =>
        request(`/api/media/v1/settings/indexers/${encodeURIComponent(id)}/test`, { method: "POST" }),
    deleteMediaIndexer: id =>
        request(`/api/media/v1/settings/indexers/${encodeURIComponent(id)}`, { method: "DELETE" }),
    youtubeSession: () => request("/api/account/session"),
    accountImportOptions: () => request("/api/account/import"),
    importAccount: browser => request("/api/account/import", { method: "POST", body: JSON.stringify({ browser }) }),
    browserAuth: () => request("/api/account/browser"),
    startBrowserAuth: () => request("/api/account/browser/start", { method: "POST" }),
    completeBrowserAuth: () => request("/api/account/browser/complete", { method: "POST" }),
    stopBrowserAuth: () => request("/api/account/browser", { method: "DELETE" }),
    disconnectYouTube: () => request("/api/account/session", { method: "DELETE" }),
};
