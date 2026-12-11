async function request(path, options = {}) {
    const response = await fetch(path, {
        ...options,
        headers: { "Content-Type": "application/json", ...(options.headers ?? {}) },
    });
    const payload = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(payload.error?.message ?? payload.error ?? `Request failed (${response.status})`);
    return payload;
}

export const api = {
    downloadUrl: video =>
        `/api/catalog/download/${encodeURIComponent(video.id)}.mp4?title=${encodeURIComponent(video.title || "video")}`,
    status: () => request("/api/status"),
    home: continuation =>
        request(`/api/catalog/home${continuation ? `?continuation=${encodeURIComponent(continuation)}` : ""}`),
    search: query => request(`/api/catalog/search?q=${encodeURIComponent(query)}`),
    channel: id => request(`/api/catalog/channel/${encodeURIComponent(id)}`),
    watchContext: id => request(`/api/catalog/watch/${encodeURIComponent(id)}`),
    watchContextContinuation: (id, continuation, replies = false) =>
        request(`/api/catalog/watch/${encodeURIComponent(id)}/continuation`, {
            method: "POST",
            body: JSON.stringify({ continuation, replies }),
        }),
    queue: () => request("/api/queue"),
    play: video => request("/api/playback/play", { method: "POST", body: JSON.stringify(video) }),
    enqueue: video => request("/api/queue", { method: "POST", body: JSON.stringify(video) }),
    removeQueueItem: id => request(`/api/queue/${encodeURIComponent(id)}`, { method: "DELETE" }),
    moveQueueItem: (id, direction) =>
        request(`/api/queue/${encodeURIComponent(id)}/move`, { method: "POST", body: JSON.stringify({ direction }) }),
    control: payload => request("/api/playback/control", { method: "POST", body: JSON.stringify(payload) }),
    kodiLibrary: type => request(`/api/kodi/library/${type}`),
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
    mediaCatalog: (query, type = "movie") =>
        request(`/api/media/v1/catalog/search?q=${encodeURIComponent(query)}&type=${encodeURIComponent(type)}`),
    discoverMedia: (type = "movie", limit = 24) =>
        request(`/api/media/v1/catalog/discover?type=${encodeURIComponent(type)}&limit=${encodeURIComponent(limit)}`),
    mediaDetails: (type, id) => request(`/api/media/v1/catalog/${encodeURIComponent(type)}/${encodeURIComponent(id)}`),
    mediaSeason: (id, season) =>
        request(`/api/media/v1/catalog/tv/${encodeURIComponent(id)}/seasons/${encodeURIComponent(season)}`),
    mediaRequests: () => request("/api/media/v1/requests"),
    mediaRequest: id => request(`/api/media/v1/requests/${encodeURIComponent(id)}`),
    createMediaRequest: (payload, idempotencyKey = "") =>
        request("/api/media/v1/requests", {
            method: "POST",
            headers: idempotencyKey ? { "Idempotency-Key": idempotencyKey } : {},
            body: JSON.stringify(payload),
        }),
    cancelMediaRequest: id => request(`/api/media/v1/requests/${encodeURIComponent(id)}`, { method: "DELETE" }),
    searchMediaReleases: id =>
        request(`/api/media/v1/requests/${encodeURIComponent(id)}/releases/search`, { method: "POST" }),
    latestMediaReleases: id => request(`/api/media/v1/requests/${encodeURIComponent(id)}/releases`),
    selectMediaRelease: (requestId, candidateId) =>
        request(
            `/api/media/v1/requests/${encodeURIComponent(requestId)}/releases/${encodeURIComponent(candidateId)}/select`,
            { method: "POST" },
        ),
    mediaJobs: (requestId = "") =>
        request(`/api/media/v1/jobs${requestId ? `?requestId=${encodeURIComponent(requestId)}` : ""}`),
    mediaJob: id => request(`/api/media/v1/jobs/${encodeURIComponent(id)}`),
    mediaDownloads: (requestId = "") =>
        request(`/api/media/v1/downloads${requestId ? `?requestId=${encodeURIComponent(requestId)}` : ""}`),
    mediaDownload: id => request(`/api/media/v1/downloads/${encodeURIComponent(id)}`),
    mediaImports: (requestId = "") =>
        request(`/api/media/v1/imports${requestId ? `?requestId=${encodeURIComponent(requestId)}` : ""}`),
    mediaImport: id => request(`/api/media/v1/imports/${encodeURIComponent(id)}`),
    kodiScans: (requestId = "") =>
        request(`/api/media/v1/kodi-scans${requestId ? `?requestId=${encodeURIComponent(requestId)}` : ""}`),
    tmdbSettings: () => request("/api/media/v1/settings/tmdb"),
    saveTmdbSettings: token =>
        request("/api/media/v1/settings/tmdb", { method: "PUT", body: JSON.stringify({ token }) }),
    testTmdbSettings: () => request("/api/media/v1/settings/tmdb/test", { method: "POST" }),
    removeTmdbSettings: () => request("/api/media/v1/settings/tmdb", { method: "DELETE" }),
    vpnStatus: () => request("/api/vpn/status"),
    saveVpnConfig: payload => request("/api/vpn/config", { method: "PUT", body: JSON.stringify(payload) }),
    removeVpnConfig: () => request("/api/vpn/config", { method: "DELETE" }),
    reconnectVpn: () => request("/api/vpn/reconnect", { method: "POST" }),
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
