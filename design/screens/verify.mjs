import fs from "node:fs";
import assert from "node:assert";
const f = fs.readFileSync("../Lichtsaal-Screen-Review.html", "utf8");
const script = f.split("<script>")[1].split("</script>")[0];
const code = script
    .replace("const $=s=>document.querySelector(s),page=$('#page')", "const page={add(){}}")
    .split("let mode=innerWidth")[0];
const { build, scenes } = new Function("Option", code + ";return {build,scenes}")(function () {});
assert.equal(scenes.length, 27);
for (const [id] of scenes)
    for (const alt of [false, true]) {
        let html = build(id, alt);
        assert(!html.includes("undefined"), id);
        assert(!html.match(/<img[^>]+src="(?!data:)/), id);
        assert(!html.match(/url\(wide|src="art|<script|<link|href=|\bfetch\(/), id);
        assert(html.includes("data:image/png;base64,") && html.includes("<style>"), id);
        if (alt) assert(!html.includes("KodiYT"), id);
        const body = html.split("<body")[1];
        if (["share", "subtitles"].includes(id))
            assert(body.includes(id === "share" ? "screen-panel" : "choice-panel"));
        if (
            [
                "library",
                "movie",
                "shows",
                "episodes",
                "youtube",
                "remote",
                "queue",
                "kodi",
                "tvBrowse",
                "tvNext",
                "requests",
            ].includes(id)
        )
            assert(body.includes("data-pic="), id);
        assert(!body.includes("null"), id);
    }
console.log("54 variants and embedded assets checked");
