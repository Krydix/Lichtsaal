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
    return (await import("data:text/javascript;base64," + Buffer.from(code).toString("base64"))).default;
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
        "/api/catalog/home": { items: [video] },
        "/api/player/options": { tracks: [], speed: 1 },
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
        location: { hash: "#/youtube", href: "http://localhost/" },
        history: { replaceState: noop, pushState: (_, __, hash) => (location.hash = hash) },
        localStorage: { getItem: () => null, setItem: noop },
        WebSocket: class {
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
        const entry = { ...video, queueId: "a" };
        pages["/api/queue"] = { queue: [entry] };
        button("Add Test to queue").props.onClick({ stopPropagation: noop });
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
        pages["/api/pair"] = { paired: true, admin: true };
        await all(root)
            .find(n => n.tag === "form")
            .props.onSubmit({ preventDefault: noop });
        await flush();
        assert.ok(button("Forget other devices"));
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
