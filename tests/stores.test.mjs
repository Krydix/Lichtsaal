import { test } from "node:test";
import assert from "node:assert/strict";
import { effectScope } from "vue";
import { usePlayback } from "../src/stores/playback.ts";
import { useLibrary } from "../src/stores/library.ts";
import { useQueue } from "../src/stores/queue.ts";
import { parseRoute } from "../src/router.ts";
import { checkPairing, identity } from "../src/stores/pairing.ts";

test("late movie results cannot replace shows or revive invalidated data", async t => {
    const scope = effectScope();
    t.after(() => scope.stop());
    const store = scope.run(useLibrary);
    const calls = [];
    t.mock.method(globalThis, "fetch", (path, { signal }) => {
        const pending = Promise.withResolvers();
        calls.push({ path, signal, ...pending });
        return pending.promise;
    });
    const movie = store.loadKodiLibrary();
    store.libraryType.value = "tvshows";
    const show = store.loadKodiLibrary();
    assert.equal(calls[0].signal.aborted, true);
    calls[1].resolve(Response.json({ items: [{ title: "Series", genre: ["Drama"] }] }));
    await show;
    calls[0].resolve(Response.json({ items: [{ title: "Movie" }] }));
    await movie;
    store.libraryQuery.value = "dram";
    assert.equal(store.filteredLibrary.value[0].title, "Series");
    const refresh = store.loadKodiLibrary(true);
    store.invalidate();
    calls[2].resolve(Response.json({ items: [{ title: "Old server" }] }));
    await refresh;
    assert.deepEqual(store.libraryItems.value, []);
});

test("live playback updates leave an in-progress scrub and volume edit alone", () => {
    const store = usePlayback();
    store.merge({ nowPlaying: { source: "kodi", id: 12 }, playback: { duration: 200, currentTime: 50, volume: 15 } });
    assert.equal(store.progress.value, 25);
    assert.equal(store.activeSource.value, "kodi");
    store.scrubbing.value = store.adjustingVolume.value = true;
    store.merge({ playback: { currentTime: 60, volume: 90 } });
    assert.equal(store.scrubberPosition.value, 50);
    assert.equal(store.volumePosition.value, 15);
    store.scrubbing.value = store.adjustingVolume.value = false;
    store.merge({ nowPlaying: null });
    assert.equal(store.activeSource.value, null);
    assert.equal(store.volumePosition.value, 90);
    assert.equal(store.progress.value, 30);
});

test("queue mutations run in order, use entry IDs and recover after errors", async t => {
    const first = Promise.withResolvers();
    const requests = [],
        snapshots = [],
        messages = [];
    t.mock.method(globalThis, "fetch", (path, options) => {
        requests.push({ path, ...options });
        return requests.length === 1 ? first.promise : Response.json({ queue: [] });
    });
    const queue = useQueue(
        v => snapshots.push(v),
        (...args) => messages.push(args),
    );
    const entry = { queueId: "a/b", id: "abcdefghijk" };
    const move = queue.moveTo(entry, "second");
    const remove = queue.remove(entry);
    await Promise.resolve();
    assert.equal(requests.length, 1);
    first.resolve(Response.json({ error: "Gone" }, { status: 404 }));
    await Promise.all([move, remove]);
    assert.equal(requests[0].path, "/api/queue/a%2Fb/move");
    assert.equal(JSON.parse(requests[0].body).target, "second");
    assert.equal(requests[1].method, "DELETE");
    assert.deepEqual(messages, [["Gone", true]]);
    assert.deepEqual(snapshots, [{ queue: [] }]);
});

test("deep links keep encoded channel IDs and tolerate broken escape sequences", () => {
    assert.deepEqual(parseRoute("#/youtube/channel/a%2Fb"), { area: "youtube", section: "channel", id: "a/b" });
    assert.equal(parseRoute("#/library/movies/%EF").id, "");
});

test("pairing removes the QR secret before any request", async t => {
    globalThis.location = { hash: "#pair=00123456", pathname: "/", search: "" };
    let cleaned;
    globalThis.history = {
        replaceState: (_, __, url) => {
            cleaned = url;
        },
    };
    t.after(() => {
        delete globalThis.location;
        delete globalThis.history;
    });
    const calls = [];
    t.mock.method(globalThis, "fetch", (path, opts) => {
        calls.push({ path, cleaned, body: opts.body });
        return Response.json({ paired: !!opts.body, admin: false });
    });
    await checkPairing();
    assert.equal(calls[0].cleaned, "/");
    assert.equal(calls[1].path, "/api/pair");
    assert.equal(JSON.parse(calls[1].body).code, "00123456");
    assert.equal(identity.value.paired, true);
});

test("each library section keeps its own query and filter until both caches are invalidated", async t => {
    const scope = effectScope();
    t.after(() => scope.stop());
    const store = scope.run(useLibrary);
    const calls = [];
    t.mock.method(globalThis, "fetch", async path => {
        calls.push(path);
        return Response.json({
            items: [path.endsWith("movies") ? { title: "Film", watched: true } : { title: "Series", watched: false }],
        });
    });
    await store.loadKodiLibrary();
    store.libraryFilter.value = "watched";
    store.libraryQuery.value = "film";
    store.libraryType.value = "tvshows";
    await store.loadKodiLibrary();
    assert.equal(store.libraryFilter.value, "all");
    assert.equal(store.libraryQuery.value, "");
    assert.equal(store.filteredLibrary.value[0].title, "Series");
    store.libraryType.value = "movies";
    await store.loadKodiLibrary();
    assert.equal(store.libraryFilter.value, "watched");
    assert.equal(store.libraryQuery.value, "film");
    assert.equal(store.filteredLibrary.value[0].title, "Film");
    assert.equal(calls.length, 2);
    store.invalidate();
    await store.loadKodiLibrary();
    store.libraryType.value = "tvshows";
    await store.loadKodiLibrary();
    assert.equal(calls.length, 4);
});
