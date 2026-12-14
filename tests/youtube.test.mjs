import { test } from "node:test";
import assert from "node:assert/strict";
import { youtubeLink } from "../src/youtube.js";
import { formatVideoMeta } from "../src/format.js";

test("YouTube cards keep the date when views are unavailable", () => {
    for (const viewCount of [-1, 0, null, undefined, NaN, Infinity, "-1"]) {
        assert.equal(formatVideoMeta({ viewCount }), "");
        assert.equal(formatVideoMeta({ viewCount, publishedText: "2 days ago" }), "2 days ago");
    }
    assert.equal(formatVideoMeta({ viewCount: 1 }), "1 view");
    assert.equal(formatVideoMeta({ viewCount: 42, publishedText: "yesterday" }), "42 views · yesterday");
});

test("YouTube link formats preserve timestamps, drop tracking and reject lookalike domains", () => {
    const id = "aBCdef12_-3";
    for (const [link, start] of [
        ["youtu.be/" + id + "?t=0", 0],
        ["https://www.youtube.com/watch?list=x&v=" + id + "&t=2m34s", 154],
        ["https://m.youtube.com/shorts/" + id + "#t=1:23", 83],
        ["https://www.youtube-nocookie.com/embed/" + id + "?start=17", 17],
        ["https://youtube.com/live/" + id + "?t=1h02m03s", 3723],
    ])
        assert.deepEqual(youtubeLink(link), { id, start });
    assert.deepEqual(youtubeLink("https://music.youtube.com/watch?v=" + id + "&si=token"), { id });
    assert.deepEqual(youtubeLink("https://youtube.com/@hello.world/videos"), { channelId: "hello.world" });
    for (const text of [
        "https://youtu.be.evil.example/" + id,
        "https://youtu.be@other.example/" + id,
        "https://youtu.be/short",
        "a normal query",
        "https://youtube.com/playlist?list=PLx",
    ])
        assert.equal(youtubeLink(text), undefined);
});
