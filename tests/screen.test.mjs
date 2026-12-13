import { test } from "node:test";
import assert from "node:assert/strict";
import { browse, details } from "../src/screen.js";

test("the widescreen rail follows the phone's focus and stays bounded at both ends", () => {
    const items = Array.from({ length: 50 }, (_, i) => ({
        title: "Movie " + i,
        posterUrl: "https://image.tmdb.org/" + i,
        overview: "A".repeat(900),
    }));
    for (const index of [0, 5, 49]) {
        const { cards } = browse("Requests", items, index);
        assert.equal(cards[0].title, items[index].title);
        assert.equal(cards[0].art, items[index].posterUrl);
        assert.equal(cards[0].description.length, 550);
        assert.equal(new Set(cards.map(c => c.title)).size, 8);
    }
    assert.equal(browse("YouTube", items, 8, true).cards.length, 5);
    assert.deepEqual(browse("Empty", [], 7).cards, []);
});

test("series details include the season's visible episodes without raw request data", () => {
    const result = details(
        "Series",
        { title: "Show", file: "private" },
        [
            { episode: 1, title: "Intro" },
            { number: 2, name: "Part two", stillUrl: "still" },
        ],
        { row: "episodes", index: 1 },
    );
    assert.equal(result.cards.length, 2);
    assert.equal(result.cards[1].title, "E2  Part two");
    assert.equal(result.cards[1].art, "still");
    assert.ok(!JSON.stringify(result).includes("private"));
});
