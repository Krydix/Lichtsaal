export interface Video {
    id: string | number;
    title: string;
    channelName?: string;
    thumbnail?: string;
    source?: "youtube" | "kodi";
    mediaType?: string;
    poster?: string;
}
interface NextEpisode {
    token: number;
    title: string;
    meta: string;
    art: string;
    seconds: number;
    duringCredits?: boolean;
}
export interface Playback {
    optionsRevision?: number;
    intro?: { start: number; end: number; token: number } | null;
    playToken?: number;
    previewToken?: number | null;
    credits?: [number, number][];
    creditsToken?: number | null;
    creditNext?: NextEpisode | null;
    nextEpisode?: NextEpisode | null;
    currentTime: number;
    duration: number;
    speed?: number;
    paused: boolean;
    buffering?: boolean;
    volume: number;
    error?: string | null;
}
export interface Snapshot {
    youtubeProgress?: Record<string, [number, number]> | null;
    playerInfo?: {
        player: "builtin" | "kodi";
        builtinAvailable: boolean;
        kodiConfigured?: boolean;
        screenAttached: boolean;
    };
    playback: Playback;
    queue: (Video & { queueId: string })[];
    nowPlaying: Video | null;
    sponsorSegments: { segment: [number, number] }[];
}
export interface Item extends Video {
    type: "movies" | "tvshows" | "episodes";
    progress: number;
    watched: boolean;
    offline?: boolean;
    nextEpisode?: Item;
    recentEpisode?: Item;
    lastPlayed?: number;
    addedAt?: number;
    resume?: { position: number; total: number };
    genre?: string[];
}
export interface Options {
    speed: number;
    maxHeight: number;
    tracks: { id: number; kind: "audio" | "sub"; language: string; title: string; selected: boolean }[];
}
export async function request<T = unknown>(path: string, options: RequestInit = {}): Promise<T> {
    const headers = new Headers(options.headers);
    if (options.body) headers.set("Content-Type", "application/json");
    const response = await fetch(path, { ...options, headers });
    const data = await response.json().catch(() => null);
    if (response.status === 401 && path !== "/api/pair") window.dispatchEvent(new Event("pairing-required"));
    if (!response.ok) throw new Error(data?.error?.message ?? data?.error ?? `Request failed (${response.status})`);
    if (data === null && response.status !== 204) throw new Error("The server returned an invalid response.");
    return data as T;
}

type PlayerChange =
    | { kind: "speed"; speed: number }
    | { kind: "subtitlesize"; scale: number }
    | { kind: "subtitledelay"; seconds: number }
    | { kind: "sub"; id: number | null }
    | { kind: "audio"; id: number }
    | { maxHeight: 0 | 720 | 1080 | 1440 | 2160 };

export function playerOptions(change?: PlayerChange, identity?: string, remember = false) {
    const path =
        change && "maxHeight" in change
            ? "/api/settings/quality"
            : remember
              ? "/api/settings/series-option"
              : "/api/player/options";
    return request<Options>(path, change ? { method: "PUT", body: JSON.stringify({ ...change, identity }) } : {});
}
