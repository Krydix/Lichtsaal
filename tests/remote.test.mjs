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
        options: [],
        children: [],
        props: {},
        style: {},
        classList: { add: noop, remove: noop },
        addEventListener: noop,
        removeEventListener: noop,
        focus: noop,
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
test("a late Play keeps Remote open, local media skips YouTube, leaving Activity aborts the request", async t => {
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
        "/api/player": { player: "builtin" },
        "/api/catalog/home": { items: [video] },
        "/api/player/options": { tracks: [], speed: 1 },
    };
    t.mock.method(globalThis, "fetch", (path, options) => {
        calls.push({ path, options });
        if (path === "/api/playback/play") return play.promise;
        if (path === "/api/media/v1/activity") return activity.promise;
        return Response.json(pages[path] ?? {});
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
        document: Object.assign(new EventTarget(), { body: element("body"), createElement: element }),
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
        assert.equal(
            calls.some(c => c.path.includes("/watch/")),
            false,
        );
        const button = label =>
            all(root).find(
                n =>
                    n.tag === "button" &&
                    (n.props["aria-label"] === label ||
                        n.text?.trim() === label ||
                        n.children.some(ch => String(ch.tag).trim() === label)),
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
    } finally {
        app.unmount();
    }
});
