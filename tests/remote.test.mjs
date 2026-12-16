// Exercise compiled templates, lifecycle hooks and network races without a browser or sockets.
import { test } from "node:test";
import { setImmediate as flush } from "node:timers/promises";
import assert from "node:assert/strict";
import { createRenderer, nextTick } from "vue";
import { build } from "vite";
import vue from "@vitejs/plugin-vue";

const noop = () => {};
function element(tag) {
    return {
        tag,
        getRootNode: () => document,
        options: [],
        children: [],
        props: {},
        style: {},
        classList: { add: noop, remove: noop },
        addEventListener: noop,
        removeEventListener: noop,
        focus: noop,
        showModal: noop,
        close: noop,
        appendChild: noop,
        pause: noop,
        load: noop,
        readyState: 1,
    };
}
const renderer = createRenderer({
    querySelector: () => document.body,
    createElement: element,
    createText: element,
    createComment: element,
    insert(node, parent, before) {
        node.parent = parent;
        parent.children.splice(before ? parent.children.indexOf(before) : parent.children.length, 0, node);
    },
    remove(node) {
        const list = node.parent.children;
        list.splice(list.indexOf(node), 1);
    },
    setText(node, value) {
        node.text = value;
    },
    setElementText(node, value) {
        node.text = value;
    },
    patchProp(node, key, _, value) {
        node.props[key] = value;
    },
    setScopeId: noop,
    parentNode: node => node.parent,
    nextSibling: node => node.parent.children[node.parent.children.indexOf(node) + 1],
});
// Isolate module-level Vue stores, including the paired role, between simulated browsers.
let browserId = 0;
async function component() {
    const result = await build({
        configFile: false,
        plugins: [
            {
                name: "no-dom-animations",
                enforce: "pre",
                transform(source, id) {
                    if (id.endsWith("App.vue")) return source.replaceAll("<Transition ", '<Transition :css="false" ');
                },
            },
            vue(),
        ],
        logLevel: "silent",
        build: {
            write: false,
            lib: { entry: "src/App.vue", formats: ["es"] },
            rollupOptions: { external: ["vue"], output: { paths: { vue: import.meta.resolve("vue") } } },
        },
    });
    const code = [result].flat()[0].output.find(file => file.isEntry).code;
    return (await import("data:text/javascript;base64," + Buffer.from(code).toString("base64") + "#" + ++browserId))
        .default;
}
function all(node) {
    return [node, ...node.children.flatMap(all)];
}
async function withRemote(t, run, screenAttached = false) {
    const App = await component();
    const calls = [],
        play = Promise.withResolvers(),
        activity = Promise.withResolvers();
    const video = { id: "abcdefghijk", title: "Test", source: "youtube" };
    const initial = {
        kodiConnected: true,
        nowPlaying: { source: "kodi", id: 37, mediaType: "movie", title: "Film" },
        queue: [],
    };
    const pages = {
        "/api/status": initial,
        "/api/player": { player: "builtin", screenAttached },
        "/api/screen": { phones: 1, mine: false, claimed: false, revision: 0 },
        "/api/catalog/home": { items: [video, { ...video, id: "another1234", title: "Another" }] },
        "/api/player/options": { tracks: [], speed: 1, maxHeight: 1080 },
    };
    t.mock.method(globalThis, "fetch", (path, options) => {
        calls.push({ path, options });
        if (path === "/api/playback/play") return play.promise;
        if (path === "/api/media/v1/activity") return activity.promise;
        return Promise.resolve(Response.json(pages[path] ?? {}));
    });
    const win = Object.assign(new EventTarget(), {
        scrollY: 0,
        scrollTo: ({ top }) => {
            win.scrollY = top;
        },
        setTimeout,
        setInterval,
        clearInterval,
    });
    const env = {
        window: win,
        Document: EventTarget,
        document: Object.assign(new EventTarget(), {
            body: element("body"),
            createElement: element,
            getElementById: () => null,
        }),
        location: { hash: "#/youtube", origin: "http://localhost", href: "http://localhost/" },
        history: { replaceState: noop, pushState: (_, __, hash) => (location.hash = hash) },
        localStorage: { getItem: () => null, setItem: noop },
        WebSocket: class {
            constructor() {
                win.socket = this;
            }
            close() {}
        },
    };
    for (const [key, value] of Object.entries(env)) {
        const descriptor = Object.getOwnPropertyDescriptor(globalThis, key);
        Object.defineProperty(globalThis, key, { value, configurable: true });
        t.after(() => {
            if (descriptor) Object.defineProperty(globalThis, key, descriptor);
            else delete globalThis[key];
        });
    }
    const root = element("root");
    const app = renderer.createApp(App);
    try {
        app.mount(root);
        await flush();
        const button = label =>
            all(root).find(
                n =>
                    n.tag === "button" &&
                    (n.props["aria-label"] === label ||
                        n.text?.trim() === label ||
                        n.children.some(ch => String(ch.tag).trim() === label)),
            );
        await run({ root, button, win, pages, calls, play, video, activity });
    } finally {
        app.unmount();
    }
}

test("a late Play keeps Remote open, local media skips YouTube, leaving Activity aborts the request", t =>
    withRemote(t, async ({ root, button, win, pages, calls, play, video, activity }) => {
        assert.equal(
            calls.some(c => c.path.includes("/watch/")),
            false,
        );
        win.scrollY = 680;
        win.dispatchEvent(new Event("scroll"));
        button("Play Test").props.onClick();
        button("Remote").props.onClick();
        await nextTick();
        assert.equal(location.hash, "#/remote");
        assert.equal(
            all(root).some(n => n.props.class === "remote-pad"),
            false,
        );
        play.resolve(Response.json({ nowPlaying: video }));
        await flush();
        assert.equal(location.hash, "#/remote");
        assert.equal(calls.filter(c => c.path.includes("/watch/")).length, 1);
        assert.equal(win.scrollY, 0);
        history.state = { remoteIndex: 0 };
        location.hash = "#/youtube";
        win.dispatchEvent(new Event("popstate"));
        await flush();
        assert.equal(win.scrollY, 680);
        assert.ok(button("Now playing Test").props.disabled);
        const entry = { ...video, id: "another1234", title: "Another", queueId: "a" };
        pages["/api/queue"] = { queue: [entry] };
        button("Add Another to queue").props.onClick({ stopPropagation: noop });
        await flush();
        assert.equal(calls.find(c => c.path === "/api/queue").options.method, "POST");
        button("Queue").props.onClick();
        await flush();
        const row = all(root).find(n => n.props["data-queue-id"] === "a");
        const swipe = {
            isPrimary: true,
            button: 0,
            target: { closest: () => null },
            pointerId: 1,
            clientX: 180,
            clientY: 120,
            currentTarget: row,
        };
        pages["/api/queue/a"] = { queue: [] };
        row.props.onPointerdown(swipe);
        row.props.onPointerup({ ...swipe, clientX: 50 });
        await flush();
        assert.equal(calls.find(c => c.path === "/api/queue/a").options.method, "DELETE");
        assert.equal(calls.filter(c => c.path === "/api/playback/play").length, 1);
        button("Requests").props.onClick();
        await flush();
        button("Activity").props.onClick();
        await flush();
        const request = calls.find(c => c.path.endsWith("/activity"));
        assert.ok(request);
        button("Remote").props.onClick();
        await nextTick();
        assert.equal(request.options.signal.aborted, true);
        activity.resolve(Response.json({ requests: [] }));
        await flush();
        button("Settings (App not open)").props.onClick();
        await flush();
        assert.ok(button("Unlock"));
        assert.equal(
            calls.some(c => c.path.endsWith("/settings/tmdb")),
            false,
        );
        assert.ok(!button("Scan library"));
        assert.ok(!calls.some(c => c.path === "/api/settings/library"));
        pages["/api/settings/library"] = {
            managedOnline: true,
            sources: [{ kind: "movies", online: false, count: 8 }],
        };
        pages["/api/pair"] = { paired: true, admin: true };
        await all(root)
            .find(n => n.tag === "form")
            .props.onSubmit({ preventDefault: noop });
        await flush();
        assert.ok(button("Forget other devices"));
        assert.ok(all(root).some(n => n.text?.trim() === "Offline"));
        assert.ok(!button("Add folder"));
        await button("Scan library").props.onClick();
        await flush();
        assert.equal(calls.find(c => c.path === "/api/kodi/scan").options.method, "POST");
        assert.equal(calls.filter(c => c.path === "/api/settings/library").length, 2);
        assert.ok(calls.some(c => c.path.endsWith("/settings/tmdb")));
        pages["/api/player"] = { player: "kodi" };
        await button("Kodi").props.onClick();
        await flush();
        button("Remote").props.onClick();
        await flush();
        assert.ok(all(root).some(n => n.props.class === "remote-pad"));
    }));

test("bottom tabs cycle the visible sections, preserve scroll and restore the last selection on return", t =>
    withRemote(t, async ({ root, button, win, pages, calls, activity }) => {
        const tab = label =>
            all(root).find(
                n =>
                    n.tag === "button" &&
                    n.parent?.props.class === "bottom-nav" &&
                    n.children.some(ch => String(ch.tag).trim() === label),
            );
        const tap = async (label, expected) => {
            tab(label).props.onClick();
            await flush();
            assert.equal(location.hash, "#/" + expected);
            assert.equal(tab(label).props["aria-current"], "page");
        };
        pages["/api/kodi/library/movies"] = { items: [] };
        pages["/api/kodi/library/tvshows"] = { items: [] };
        await tap("Library", "library/movies");
        assert.equal(tab("Library").props["aria-description"], "Tap again for TV Shows");
        win.scrollY = 420;
        await tap("Library", "library/tvshows");
        assert.equal(win.scrollY, 0);
        win.scrollY = 160;
        await tap("Library", "library/movies");
        assert.equal(win.scrollY, 420);
        await tap("Library", "library/tvshows");
        assert.equal(win.scrollY, 160);
        assert.equal(calls.filter(c => c.path.startsWith("/api/kodi/library/")).length, 2);
        await tap("Requests", "requests/movies");
        const requestSearch = () => all(root).find(n => n.tag === "input" && n.props.type === "search");
        requestSearch().props["onUpdate:modelValue"]("Arrival");
        await flush();
        await tap("Requests", "requests/tvshows");
        assert.equal(requestSearch().value, "");
        await tap("Requests", "requests/activity");
        assert.ok(calls.some(c => c.path.endsWith("/activity")));
        await tap("Requests", "requests/movies");
        assert.equal(requestSearch().value, "Arrival");
        assert.equal(calls.filter(c => c.path.includes("/catalog/search")).length, 0);
        assert.equal(calls.find(c => c.path.endsWith("/activity")).options.signal.aborted, true);
        activity.resolve(Response.json({ requests: [] }));
        assert.equal(calls.filter(c => c.path.includes("/catalog/discover")).length, 2);
        await tap("Library", "library/tvshows");
        await tap("YouTube", "youtube");
        await tap("YouTube", "youtube/search");
        await tap("YouTube", "youtube/queue");
        await tap("YouTube", "youtube");
        button("Search").props.onClick();
        await flush();
        await tap("YouTube", "youtube/queue");
        await tap("Remote", "remote");
        await tap("Remote", "remote");
        await tap("YouTube", "youtube/queue");
        await tap("YouTube", "youtube");
        assert.equal(
            all(root).filter(n => n.props["aria-current"] === "page" && n.parent?.props.class === "bottom-nav").length,
            1,
        );
    }));

test("TV browsing is opt-in, follows navigation and stops publishing after a takeover", t =>
    withRemote(
        t,
        async ({ button, pages, calls, win }) => {
            const messages = () => calls.filter(c => c.path === "/api/screen").map(c => JSON.parse(c.options.body));
            assert.deepEqual(
                messages().map(m => m.action),
                ["presence"],
            );
            assert.equal(messages()[0].browse, undefined);
            button("Watch together").props.onClick();
            await flush();
            pages["/api/screen"] = { mine: true, claimed: true, revision: 1, phones: 1 };
            button("Show on TV").props.onClick();
            await flush();
            assert.equal(messages().at(-1).action, "claim");
            assert.equal(messages().at(-1).browse.cards[0].title, "Test");
            pages["/api/kodi/library/movies"] = {
                items: [
                    { title: "Film", id: 2, file: "/private/file.mkv", plot: "Summary", year: 2026 },
                    { title: "Next title", id: 3 },
                ],
            };
            button("Library").props.onClick();
            await flush();
            const sync = async () => {
                document.dispatchEvent(new Event("visibilitychange"));
                await flush();
            };
            await sync();
            assert.equal(messages().at(-1).action, "update");
            assert.equal(messages().at(-1).revision, 1);
            assert.equal(messages().at(-1).browse.cards[0].description, "Summary");
            assert.ok(!JSON.stringify(messages()).includes("/private/"));
            document.elementFromPoint = () => ({ closest: () => ({ dataset: { tvIndex: "1" } }) });
            win.dispatchEvent(new Event("scroll"));
            await new Promise(resolve => setTimeout(resolve, 240));
            assert.equal(messages().at(-1).browse.cards[0].title, "Next title");
            delete document.elementFromPoint;
            button("Requests").props.onClick();
            await flush();
            await sync();
            assert.equal(messages().at(-1).browse.section, "Requests · Movies");
            button("Settings (Player ready)").props.onClick();
            await flush();
            await sync();
            assert.deepEqual(messages().at(-1).browse, { section: "Browsing paused" });
            pages["/api/screen"] = { mine: false, claimed: true, revision: 2, phones: 2 };
            await sync();
            assert.ok(button("Take over TV"));
            button("Remote").props.onClick();
            win.dispatchEvent(new Event("scroll"));
            await sync();
            assert.equal(messages().at(-1).browse, undefined);
            button("Show QR code to invite someone").props.onClick();
            await flush();
            assert.equal(messages().at(-1).action, "invite");
            assert.equal(messages().at(-1).browse, undefined);
        },
        true,
    ));

test("search follows the visible keyboard, keeps clear in the field and dismisses on outside taps", t =>
    withRemote(t, async ({ root, button, win, pages, calls, video }) => {
        const viewport = Object.assign(new EventTarget(), { height: 844, offsetTop: 0, scale: 1 });
        Object.assign(win, { innerHeight: 844, visualViewport: viewport });
        button("Search").props.onClick();
        await flush();
        const field = all(root).find(n => n.props.class === "search-field");
        const input = field.children.find(n => n.tag === "input");
        const form = field.parent;
        const shell = all(root).find(n => n.props.class === "app-shell");
        const classes = new Set();
        const styles = new Map();
        shell.style = { setProperty: styles.set.bind(styles), removeProperty: styles.delete.bind(styles) };
        form.classList = { add: classes.add.bind(classes), remove: classes.delete.bind(classes) };
        field.closest = selector => (selector === ".search-dock" ? form : shell);
        let inside = false;
        form.contains = field.contains = () => inside;
        let focused = false;
        input.blur = () => {
            focused = false;
            input.props.onBlur();
        };
        input.focus = () => {
            focused = true;
            input.props.onFocus();
        };
        input.focus();
        assert.equal(classes.size, 0);
        viewport.height = 512;
        viewport.dispatchEvent(new Event("resize"));
        assert.ok(classes.has("raised"));
        assert.equal(styles.get("--keyboard-inset"), "332px");
        viewport.offsetTop = 34;
        viewport.dispatchEvent(new Event("scroll"));
        assert.equal(styles.get("--keyboard-inset"), "298px");
        inside = true;
        document.dispatchEvent(new Event("click"));
        assert.ok(focused);
        input.props["onUpdate:modelValue"]("first");
        await nextTick();
        button("Clear search").props.onClick();
        await nextTick();
        assert.equal(input.value, "");
        assert.ok(focused);
        inside = false;
        const tap = Object.assign(new Event("pointerup", { cancelable: true }), { pointerType: "touch" });
        assert.equal(document.dispatchEvent(tap), true);
        assert.equal(focused, false);
        assert.equal(styles.size, 0);
        assert.equal(classes.size, 0);
        input.focus();
        input.props["onUpdate:modelValue"]("more music");
        pages["/api/catalog/search?q=more%20music"] = { items: [video] };
        win.scrollY = 950;
        await form.props.onSubmit({ preventDefault: noop });
        await flush();
        assert.equal(win.scrollY, 0);
        assert.equal(focused, false);
        input.focus();
        document.dispatchEvent(new Event("click"));
        button("Play Test").props.onClick();
        assert.equal(focused, false);
        assert.equal(calls.filter(c => c.path === "/api/playback/play").length, 1);
        input.focus();
        pages["/api/kodi/library/movies"] = { items: [] };
        button("Library").props.onClick();
        await flush();
        viewport.dispatchEvent(new Event("resize"));
        assert.equal(styles.size, 0);
    }));

test("library filters immediately and clearing a submitted request returns to discovery", t =>
    withRemote(t, async ({ root, button, pages, calls, win }) => {
        const input = () => all(root).find(n => n.tag === "input" && n.props.type === "search");
        const posters = () => all(root).filter(n => n.props.class === "poster-card");
        pages["/api/kodi/library/movies"] = {
            items: [
                { id: 1, title: "Arrival" },
                { id: 2, title: "Dune" },
            ],
        };
        button("Library").props.onClick();
        await flush();
        assert.equal(posters().length, 2);
        win.scrollY = 950;
        input().props["onUpdate:modelValue"]("Dune");
        await nextTick();
        assert.equal(win.scrollY, 0);
        assert.equal(posters().length, 1);
        button("Clear search").props.onClick();
        await nextTick();
        assert.equal(posters().length, 2);
        button("Requests").props.onClick();
        await flush();
        const discoverCount = () => calls.filter(c => c.path.includes("/catalog/discover")).length;
        assert.equal(discoverCount(), 1);
        input().props["onUpdate:modelValue"]("  Arrival  ");
        await nextTick();
        let blurred = false;
        input().blur = () => {
            blurred = true;
        };
        win.scrollY = 880;
        await input().parent.parent.props.onSubmit({ preventDefault: noop });
        await flush();
        assert.ok(blurred);
        assert.equal(win.scrollY, 0);
        assert.ok(calls.some(c => c.path.endsWith("/catalog/search?q=Arrival&type=movie")));
        button("Clear search").props.onClick();
        await flush();
        assert.equal(discoverCount(), 2);
        assert.equal(input().value, "");
    }));

function choices(parent) {
    return all(parent).filter(node => node.props.role === "option");
}

test("the custom library menu supports keyboard selection and the request menus share one quality", t =>
    withRemote(t, async ({ root, button, pages, win }) => {
        pages["/api/kodi/library/movies"] = {
            items: [
                { id: 1, title: "Dune", watched: true },
                { id: 2, title: "Arrival", watched: false },
            ],
        };
        button("Library").props.onClick();
        await flush();
        const trigger = button("Filter by watched state: All");
        assert.ok(trigger);
        assert.equal(trigger.props.type, "button");
        assert.equal(
            all(root).some(n => n.tag === "select"),
            false,
        );
        await trigger.props.onClick();
        const list = all(root).find(n => n.props.role === "listbox");
        assert.equal(choices(list)[0].props["aria-selected"], true);
        const key = key => list.props.onKeydown({ key, preventDefault: noop });
        key("End");
        await nextTick();
        assert.equal(list.props["aria-activedescendant"], choices(list)[2].props.id);
        win.scrollY = 665;
        key("Enter");
        await nextTick();
        assert.equal(win.scrollY, 0);
        assert.equal(trigger.props["aria-expanded"], false);
        assert.ok(button("Filter by watched state: Watched"));
        assert.equal(all(root).filter(n => n.props.class === "poster-card").length, 1);

        const movie = { title: "Arrival", media: { type: "movie", id: "42", source: "tmdb" } };
        pages["/api/media/v1/catalog/discover?type=movie&limit=24"] = { items: [movie] };
        pages["/api/media/v1/catalog/movie/42"] = movie;
        button("Requests").props.onClick();
        await flush();
        await button("Quality to request: 1080p").props.onClick();
        choices(root)[1].props.onClick();
        await nextTick();
        assert.ok(button("Quality to request: 4K"));
        const detail = button("View details for Arrival");
        await detail.props.onClick({ currentTarget: detail });
        await flush();
        const inDetails = label => all(document.body).find(n => n.props["aria-label"] === label);
        await inDetails("Request quality profile: 4K").props.onClick();
        const menu = all(document.body).find(n => n.tag === "dialog");
        let stopped = false;
        for (const handler of [menu.props.onKeydown].flat())
            handler({ key: "Escape", stopPropagation: () => (stopped = true), preventDefault: noop });
        await nextTick();
        assert.ok(stopped);
        assert.equal(inDetails("Request quality profile: 4K").props["aria-expanded"], false);
        await inDetails("Request quality profile: 4K").props.onClick();
        choices(document.body)[2].props.onClick();
        await nextTick();
        inDetails("Close details").props.onClick();
        await nextTick();
        assert.ok(button("Quality to request: Any quality"));
    }));

test("player menus preserve numeric speeds and track IDs, subtitle Off and resolution limits", t =>
    withRemote(t, async ({ root, button, pages, calls }) => {
        const options = pages["/api/player/options"];
        options.tracks = [
            { id: 12, kind: "audio", title: "English", selected: true },
            { id: 41, kind: "audio", language: "de" },
            { id: 33, kind: "sub", language: "fr", selected: true },
        ];
        button("Remote").props.onClick();
        await flush();
        const pick = async (label, index, command, path = "/api/player/options") => {
            const trigger = button(label);
            assert.ok(trigger, label);
            await trigger.props.onClick();
            const list = all(root).find(n => n.props.role === "listbox");
            choices(list)[index].props.onClick();
            await flush();
            const request = calls.findLast(c => c.path === path && c.options.method === "PUT");
            assert.deepEqual(JSON.parse(request.options.body), command);
            assert.equal(trigger.props["aria-expanded"], false);
        };
        await pick("Speed: 1×", 3, { kind: "speed", speed: 1.25 });
        await pick("Audio: English", 1, { kind: "audio", id: 41 });
        await pick("Subtitles: French", 0, { kind: "sub", id: null });
        const prefs = { audio: "original", subtitles: "automatic", subtitleLanguage: "en" };
        const settings = "/api/settings/languages";
        pages[settings] = { preferences: prefs, codes: ["en", "de", "fr"] };
        button("Settings (App not open)").props.onClick();
        await flush();
        if (button("Unlock")) {
            pages["/api/pair"] = { paired: true, admin: true };
            await all(root)
                .find(n => n.tag === "form")
                .props.onSubmit({ preventDefault: noop });
            await flush();
        }
        assert.ok(button("Subtitle language: English"));
        pages[settings] = { ...pages[settings], preferences: { ...prefs, subtitles: "off" } };
        await pick("Subtitles: Automatic", 0, { ...prefs, subtitles: "off" }, settings);
        assert.equal(button("Subtitle language: English"), undefined);
        assert.ok(button("Audio language: Original"));
        pages["/api/settings/quality"] = { ...options, maxHeight: 2160 };
        await pick("YouTube quality: Up to 1080p", 3, { maxHeight: 2160 }, "/api/settings/quality");
        assert.ok(button("YouTube quality: Up to 2160p · 4K"));
    }));

test("credit actions precede the countdown and only target the current episode", t =>
    withRemote(t, async ({ button, win, calls }) => {
        const push = (type, payload) => win.socket.onmessage({ data: JSON.stringify({ type, payload }) });
        const offer = { token: 9, meta: "Test · S1 E2", title: "Next", seconds: 0, art: "", duringCredits: true };
        push("state", {
            nowPlaying: { source: "builtin", mediaType: "episode", title: "Current" },
            playback: { creditNext: offer, creditsToken: 9 },
        });
        await nextTick();
        assert.ok(button("Watch credits full screen"));
        assert.ok(button("Next episode"));
        assert.equal(button("Cancel · 0s"), undefined);
        await button("Next episode").props.onClick();
        const command = () => JSON.parse(calls.findLast(c => c.path === "/api/playback/control").options.body);
        assert.deepEqual(command(), { action: "playNextEpisode", token: 9 });
        push("playback", { nextEpisode: { ...offer, seconds: 6 } });
        await nextTick();
        assert.ok(button("Next episode"));
        assert.ok(button("Watch credits full screen"));
        await button("Cancel · 6s").props.onClick();
        assert.deepEqual(command(), { action: "cancelNextEpisode", token: 9 });
        push("playback", { nextEpisode: null, creditsToken: 10 });
        await nextTick();
        assert.equal(button("Next episode"), undefined);
        assert.ok(button("Watch credits full screen"));
        push("playback", { creditsToken: null });
        await nextTick();
        assert.equal(button("Watch credits full screen"), undefined);
    }));

test("the TV countdown is shared across tabs and disappears on cancellation", t =>
    withRemote(t, async ({ button, win, calls }) => {
        const push = (type, payload) => win.socket.onmessage({ data: JSON.stringify({ type, payload }) });
        const nextEpisode = { token: 12, meta: "Test · S1 E2", title: "A second episode", seconds: 10, art: "" };
        push("state", { nowPlaying: null, playback: { nextEpisode } });
        await nextTick();
        assert.ok(button("Play now · 10s"));
        button("Remote").props.onClick();
        push("playback", { nextEpisode: { ...nextEpisode, seconds: 7 } });
        await nextTick();
        assert.ok(button("Play now · 7s"));
        await button("Cancel").props.onClick();
        assert.deepEqual(JSON.parse(calls.findLast(c => c.path === "/api/playback/control").options.body), {
            action: "cancelNextEpisode",
            token: 12,
        });
        push("playback", { nextEpisode: null });
        await nextTick();
        assert.equal(button("Play now · 7s"), undefined);
    }));

test("Kodi offers readable subtitle choices while hiding a single audio track and mpv controls", t =>
    withRemote(t, async ({ win, button, pages, root, calls }) => {
        pages["/api/player/options"].tracks = [
            { id: 1, kind: "audio", language: "de", selected: true },
            { id: 1, kind: "sub", language: "en", forced: true, selected: true },
        ];
        win.socket.onmessage({
            data: JSON.stringify({
                type: "state",
                payload: {
                    playerInfo: { player: "kodi" },
                    nowPlaying: { source: "kodi", mediaType: "movie", id: 2, identity: "movie:2" },
                },
            }),
        });
        button("Remote").props.onClick();
        await flush();
        assert.equal(button("Audio: German"), undefined);
        assert.equal(button("Speed: 1×"), undefined);
        await button("Subtitles: English · Foreign dialogue").props.onClick();
        assert.equal(button("Show subtitles earlier"), undefined);
        choices(all(root).find(n => n.props.role === "listbox"))[0].props.onClick();
        await flush();
        const cmd = calls.findLast(c => c.path === "/api/player/options" && c.options.method === "PUT");
        assert.deepEqual(JSON.parse(cmd.options.body), { kind: "sub", id: null, identity: "movie:2" });
    }));

test("pasting a timed link resolves only that video, preserves time through Play next and undoes the exact row", t =>
    withRemote(t, async ({ root, button, calls, pages, video, win }) => {
        const click = label => button(label).props.onClick({ stopPropagation: noop });
        win.scrollY = 520;
        click("Search");
        await flush();
        const field = all(root).find(n => n.props.class === "search-field");
        const input = field.children.find(n => n.tag === "input");
        input.blur = noop;
        pages["/api/catalog/video/abcdefghijk"] = { items: [{ ...video, duration: 600 }] };
        let prevented = false;
        input.props.onPaste({
            clipboardData: { getData: () => "https://youtu.be/abcdefghijk?si=ignored&t=1m12s" },
            preventDefault() {
                prevented = true;
            },
        });
        await flush();
        assert.ok(prevented);
        assert.equal(calls.at(-1).path, "/api/catalog/video/abcdefghijk");
        assert.ok(button("Play Test"));
        assert.ok(!calls.some(c => c.path.includes("/playback/play")));
        pages["/api/queue"] = {
            queue: [{ ...video, queueId: "a", startSeconds: 72, duration: 600 }],
            addedQueueId: "a",
        };
        click("More actions for Test");
        await flush();
        click("Play next");
        await flush();
        assert.ok(button("Test already queued").props.disabled);
        const body = JSON.parse(calls.find(c => c.path === "/api/queue").options.body);
        assert.equal(body.playNext, true);
        assert.equal(body.startSeconds, 72);
        pages["/api/queue/a"] = { queue: [] };
        click("Undo");
        await flush();
        assert.equal(calls.at(-1).path, "/api/queue/a");
        assert.equal(calls.at(-1).options.method, "DELETE");
        assert.ok(button("Add Test to queue"));
        click("Clear search");
        await flush();
        assert.equal(button("Play Test"), undefined);
        click("Home");
        await flush();
        assert.equal(win.scrollY, 520);
    }));

test("search predictions are temporary, submit the selection and remember only local searches", t =>
    withRemote(t, async ({ root, button, calls, pages, video }) => {
        const storage = new Map();
        localStorage.setItem = storage.set.bind(storage);
        localStorage.getItem = storage.get.bind(storage);
        button("Search").props.onClick();
        await flush();
        const field = all(root).find(n => n.props.class === "search-field");
        const input = field.children.find(n => n.tag === "input");
        field.closest = () => null;
        input.blur = () => input.props.onBlur();
        input.focus = () => input.props.onFocus();
        input.focus();
        pages["/api/catalog/suggestions?q=bea"] = ["beatles", "beaches"];
        pages["/api/catalog/search?q=beatles"] = {
            items: [video],
            channel: { channelId: "UC123", channelName: "Beatles" },
            nextOffset: 24,
        };
        input.props["onUpdate:modelValue"]("bea");
        await new Promise(resolve => setTimeout(resolve, 300));
        assert.equal(calls.at(-1).path, "/api/catalog/suggestions?q=bea");
        const options = () => all(root).filter(n => n.props.role === "option");
        assert.equal(options().length, 2);
        options()[0].props.onClick();
        await flush();
        assert.equal(options().length, 0);
        assert.ok(button("Play Test"));
        assert.ok(all(root).some(n => n.props.class === "channel-result"));
        pages["/api/catalog/search?q=beatles&offset=24"] = {
            items: [video, { id: "abcdefghijkl".slice(1), title: "Another upload" }],
        };
        button("More results").props.onClick();
        await flush();
        assert.ok(button("Play Another upload"));
        assert.equal(all(root).filter(n => n.props["aria-label"] === "Play Test").length, 1);
        button("Clear search").props.onClick();
        await flush();
        assert.equal(options().length, 1);
        assert.equal(options()[0].children.at(-1).text, "beatles");
    }));

test("resume, start over and chapter taps use the existing playback controls", t =>
    withRemote(t, async ({ button, play, video, calls, root, pages }) => {
        pages["/api/catalog/watch/" + video.id] = {
            comments: [
                {
                    id: "one",
                    author: "Author",
                    text: "Try 1:15, not 11:30",
                    replies: [{ id: "two", author: "Another", text: "0:25" }],
                },
            ],
        };
        button("Play Test").props.onClick();
        play.resolve(
            Response.json({
                nowPlaying: {
                    ...video,
                    startedFrom: 70,
                    startToken: 17,
                    chapters: [
                        { title: "Intro", start: 0 },
                        { title: "Live", start: 60 },
                    ],
                },
                playback: { duration: 600, currentTime: 70, buffering: false, paused: false },
            }),
        );
        await flush();
        assert.ok(button("Chapters: Live"));
        button("Start over").props.onClick();
        await flush();
        const lastControl = () => JSON.parse(calls.filter(c => c.path === "/api/playback/control").at(-1).options.body);
        assert.deepEqual(lastControl(), { action: "seek", seconds: 0, startToken: 17 });
        await button("Chapters: Live").props.onClick();
        await flush();
        all(root)
            .find(n => n.props.role === "option")
            .props.onClick();
        await flush();
        assert.deepEqual(lastControl(), { action: "seek", seconds: 0 });
        button("Jump to 1:15").props.onClick();
        await flush();
        assert.equal(lastControl().seconds, 75);
        assert.equal(button("Jump to 11:30"), undefined);
        button("1 reply").props.onClick();
        await flush();
        button("Jump to 0:25").props.onClick();
        await flush();
        assert.equal(lastControl().seconds, 25);
    }));

test("shared progress draws on cards and queue totals honor link offsets before resume points", t =>
    withRemote(t, async ({ button, play, video, root }) => {
        button("Play Test").props.onClick();
        const another = { id: "another1234", title: "Another", duration: 600, queueId: "a" };
        const timed = { id: "12345678901", title: "Timed", duration: 600, startSeconds: 60, queueId: "b" };
        play.resolve(
            Response.json({
                nowPlaying: video,
                youtubeProgress: { [another.id]: [300, 600], [timed.id]: [240, 600] },
                queue: [another, timed],
            }),
        );
        await flush();
        assert.ok(all(root).some(n => n.text === "2 · 14m"));
        button("Home").props.onClick();
        await flush();
        const card = button("Play Another");
        assert.ok(card.children.some(n => n.props.class === "mini-progress" && n.props.style.width === "50%"));
        assert.ok(button("Another already queued").props.disabled);
    }));

test("Mac remotes can upgrade from guest to household and owner without showing credential forms", t =>
    withRemote(t, async ({ root, button, pages, calls }) => {
        button("Settings (App not open)").props.onClick();
        await flush();
        const upgrade = async admin => {
            pages["/api/pair"] = { paired: true, admin, household: true, nativeSettings: true };
            await all(root)
                .find(n => n.tag === "form")
                .props.onSubmit({ preventDefault: noop });
            await flush();
        };
        assert.ok(all(root).some(n => n.text?.includes("Settings → Pair phone")));
        assert.ok(all(root).some(n => n.text === "Remote address · http://localhost"));
        await upgrade(false);
        assert.ok(all(root).some(n => n.text?.includes("Household access active")));
        assert.ok(!button("Forget other devices"));
        await upgrade(true);
        assert.ok(button("Forget other devices"));
        assert.ok(button("Scan library"));
        assert.ok(!all(root).some(n => n.tag === "input" && n.props.type === "password"));
        assert.ok(!calls.some(c => c.path.includes("/account/") || c.path.includes("/media/v1/settings/")));
    }));

test("intro and credit controls apply only to the matching playback", t =>
    withRemote(t, async ({ button, win, calls }) => {
        const push = payload => win.socket.onmessage({ data: JSON.stringify({ type: "playback", payload }) });
        const command = () => JSON.parse(calls.findLast(c => c.path === "/api/playback/control").options.body);
        push({ intro: { start: 5, end: 42, token: 8 }, currentTime: 3 });
        await nextTick();
        assert.equal(button("Skip intro"), undefined);
        push({ currentTime: 5 });
        await nextTick();
        await button("Skip intro").props.onClick();
        assert.deepEqual(command(), { action: "seek", seconds: 42, startToken: 8 });
        push({ currentTime: 42 });
        await nextTick();
        assert.equal(button("Skip intro"), undefined);
        push({ currentTime: 1600, creditsToken: 8 });
        await nextTick();
        await button("Watch credits full screen").props.onClick();
        assert.deepEqual(command(), { action: "watchCredits", token: 8 });
        push({ creditsToken: null });
        await nextTick();
        assert.equal(button("Watch credits full screen"), undefined);
    }));

test("phone drag previews locally, paints muted ranges and seeks once on release", t =>
    withRemote(t, async ({ root, win, button, calls }) => {
        button("Remote").props.onClick();
        const push = payload => win.socket.onmessage({ data: JSON.stringify({ type: "playback", payload }) });
        push({
            duration: 100,
            currentTime: 9,
            playToken: 42,
            previewToken: 42,
            intro: { start: 5, end: 15, token: 42 },
            credits: [
                [75, 85],
                [90, 100],
            ],
        });
        await flush();
        const slider = () => all(root).find(n => n.props["aria-label"] === "Playback position").props;
        const seeks = () => calls.filter(c => c.path === "/api/playback/control").map(c => JSON.parse(c.options.body));
        const event = seconds => ({
            button: 0,
            pointerId: 7,
            preventDefault: noop,
            clientX: 8 + seconds,
            currentTarget: { setPointerCapture: noop, getBoundingClientRect: () => ({ left: 0, width: 116 }) },
        });
        assert.match(slider().style["--cues"], /5% 15%.*75% 85%.*90% 100%/);
        slider().onPointerdown(event(24));
        slider().onPointermove(event(60));
        push({ currentTime: 10 });
        await new Promise(resolve => setTimeout(resolve, 85));
        assert.equal(slider().value, 60);
        assert.ok(all(root).some(n => n.props.src === "/api/playback/preview?token=42&seconds=60"));
        assert.deepEqual(seeks(), []);
        slider().onPointerup(event(68));
        slider().onLostpointercapture(event(68));
        await flush();
        assert.deepEqual(seeks(), [{ action: "seek", seconds: 68, startToken: 42 }]);
        assert.ok(!all(root).some(n => n.props.src?.includes("/playback/preview")));
        slider().onPointerdown(event(50));
        slider().onPointercancel(event(50));
        await nextTick();
        assert.equal(slider().value, 68);
        slider().onPointerdown(event(75));
        push({ playToken: 43, previewToken: null, currentTime: 1 });
        await nextTick();
        slider().onPointerup(event(80));
        await flush();
        assert.equal(slider().value, 1);
        assert.equal(seeks().length, 1);
    }));
