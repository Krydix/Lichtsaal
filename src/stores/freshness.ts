// The desktop app serves this remote, so an app update ships a new remote too.
// A phone can keep the old page open (or cached) for days, though, so compare
// the build this page came from with the one the app serves now, and reload.

export interface FreshnessDeps {
    fetch: (url: string, init: RequestInit) => Promise<Response>;
    reload: () => void;
    storage?: Pick<Storage, "getItem" | "setItem">;
    /** True while reloading would throw away something the person is doing. */
    busy?: () => boolean;
}

const RELOADED = "lichtsaal.reloadedFor";

export function createFreshness(build: string | undefined, deps: FreshnessDeps) {
    let pending: Promise<boolean> | undefined;
    let waiting: string | undefined;

    function apply(served: string): boolean {
        // One reload per new build: if the page is still old afterwards
        // (a stubborn cache, say), looping would only make the remote unusable.
        if (deps.storage?.getItem(RELOADED) === served) return false;
        if (deps.busy?.()) {
            waiting = served;
            return false;
        }
        deps.storage?.setItem(RELOADED, served);
        deps.reload();
        return true;
    }

    async function fetchBuild(): Promise<string | undefined> {
        const response = await deps.fetch("/version.json", { cache: "no-store" });
        if (!response.ok) return undefined;
        const { build: served } = (await response.json()) as { build?: unknown };
        return typeof served === "string" && served ? served : undefined;
    }

    /** Resolves true when the page is about to reload into a newer build. */
    function check(): Promise<boolean> {
        if (!build) return Promise.resolve(false);
        if (waiting) return Promise.resolve(apply(waiting));
        pending ??= fetchBuild()
            .then(served => (served && served !== build ? apply(served) : false))
            .catch(() => false)
            .finally(() => (pending = undefined));
        return pending;
    }

    return { check };
}

declare global {
    interface ImportMetaEnv {
        readonly LICHTSAAL_BUILD?: string;
    }
    interface ImportMeta {
        readonly env?: ImportMetaEnv;
    }
}

let current: ReturnType<typeof createFreshness> | undefined;

/** Ask whether the app has a newer remote. A no-op in development and tests. */
export function checkForNewRemote(): void {
    void current?.check();
}

function typing(): boolean {
    const field = document.activeElement;
    return (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) && field.value !== "";
}

/** Check when the page comes back into view, and every few minutes while it is in view. */
export function watchForNewRemote(build = import.meta.env?.LICHTSAAL_BUILD): void {
    if (!build || current) return;
    current = createFreshness(build, {
        fetch: (url, init) => fetch(url, init),
        reload: () => location.reload(),
        storage: sessionStorage,
        busy: typing,
    });
    const visible = () => {
        if (!document.hidden) checkForNewRemote();
    };
    document.addEventListener("visibilitychange", visible);
    window.addEventListener("pageshow", visible);
    window.addEventListener("online", visible);
    window.setInterval(visible, 5 * 60_000);
    visible();
}
