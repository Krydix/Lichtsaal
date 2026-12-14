import { test } from "node:test";
import assert from "node:assert/strict";
import { readPreference, writePreference } from "../src/preferences.js";

test("upgrade preserves remote settings and gives newer Lichtsaal choices priority", t => {
    const data = new Map([
        ["kodiyt-remote:mode", "library"],
        ["kodiyt-remote:youtube-view", "rich"],
        ["kodiyt-remote:recent-youtube", '["Berlin"]'],
        ["kodiyt:quality-profile", "4k"],
        ["kodiyt:cleared-media-requests", '["old"]'],
        ["lichtsaal:mode", "requests"],
    ]);
    const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    t.after(() => {
        if (previous) Object.defineProperty(globalThis, "localStorage", previous);
        else delete globalThis.localStorage;
    });
    const storage = { getItem: key => data.get(key) ?? null, setItem: (key, value) => data.set(key, value) };
    Object.defineProperty(globalThis, "localStorage", { configurable: true, value: storage });
    assert.equal(readPreference("mode"), "requests");
    assert.equal(readPreference("youtube-view"), "rich");
    assert.equal(readPreference("recent-youtube"), '["Berlin"]');
    assert.equal(readPreference("quality-profile"), "4k");
    assert.equal(data.get("lichtsaal:quality-profile"), "4k");
    writePreference("quality-profile", "1080p");
    assert.equal(readPreference("quality-profile"), "1080p");
    storage.setItem = () => {
        throw new Error("read-only");
    };
    assert.equal(readPreference("cleared-media-requests"), '["old"]');
});
