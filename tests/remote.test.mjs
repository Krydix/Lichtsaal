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
        "/api/catalog/home": { items: [video, { ...video, id: "another1234", title: "Another" }] },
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
