import { test } from "node:test";
import assert from "node:assert/strict";
import { createFreshness } from "../src/stores/freshness.ts";

function harness(served, { busy = false } = {}) {
    const state = { reloads: 0, requests: [], busy, served, store: new Map() };
    const deps = {
        fetch: async (url, init) => {
            state.requests.push({ url, init });
            return typeof state.served === "string"
                ? Response.json({ build: state.served })
                : new Response("", { status: 404 });
        },
        reload: () => state.reloads++,
        storage: { getItem: key => state.store.get(key) ?? null, setItem: (key, value) => state.store.set(key, value) },
        busy: () => state.busy,
    };
    return { state, deps };
}

test("a remote that matches the app stays put and asks past the cache", async () => {
    const { state, deps } = harness("a");
    assert.equal(await createFreshness("a", deps).check(), false);
    assert.equal(state.reloads, 0);
    assert.deepEqual(state.requests, [{ url: "/version.json", init: { cache: "no-store" } }]);
});

test("an older remote reloads once into the app's build, never in a loop", async () => {
    const { state, deps } = harness("b");
    assert.equal(await createFreshness("a", deps).check(), true);
    // The reloaded page is somehow still the old one: leave it usable.
    assert.equal(await createFreshness("a", deps).check(), false);
    assert.equal(state.reloads, 1);
    state.served = "c";
    assert.equal(await createFreshness("a", deps).check(), true);
    assert.equal(state.reloads, 2);
});

test("an update waits until the person is done typing", async () => {
    const { state, deps } = harness("b", { busy: true });
    const freshness = createFreshness("a", deps);
    assert.equal(await freshness.check(), false);
    state.busy = false;
    assert.equal(await freshness.check(), true);
    assert.equal(state.reloads, 1);
});

test("development builds, missing files and offline apps never reload", async () => {
    const offline = harness("b");
    offline.deps.fetch = async () => {
        throw new TypeError("offline");
    };
    assert.equal(await createFreshness("a", offline.deps).check(), false);
    const missing = harness(undefined);
    assert.equal(await createFreshness("a", missing.deps).check(), false);
    const dev = harness("b");
    assert.equal(await createFreshness("", dev.deps).check(), false);
    assert.equal(dev.state.requests.length, 0);
    assert.equal(offline.state.reloads + missing.state.reloads + dev.state.reloads, 0);
});
