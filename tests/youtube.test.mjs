import { test } from "node:test";
import assert from "node:assert/strict";
import { youtubeLink } from "../src/youtube.js";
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
