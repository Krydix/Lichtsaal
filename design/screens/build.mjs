import fs from "node:fs";
const f = p => fs.readFileSync(p, "utf8");
const art = id => fs.readFileSync(id).toString("base64");
const arch =
    '<svg viewBox="0 0 34 27" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="3"><path d="M2 26V9Q2 2 9 2H25Q32 2 32 9V26M8 26V12Q8 8 12 8H22Q26 8 26 12V26M14 26V16Q14 14 16 14H18Q20 14 20 16V26"/></svg>';
const css = f("scoped.css") + f("../../src/styles.css");
const screens = JSON.parse(f("screens.json"));
const warm = css.replace(/#([0-9a-f]{6})/gi, (str, col) => {
    let [r, g, b] = col.match(/../g).map(x => parseInt(x, 16));
    if (col === "ff334f") return "#fa624a";
    if (b - r > 0 && b - r <= 45 && b >= g && g >= r)
        return "#" + [Math.min(255, g + 4), g, Math.max(0, r - 1)].map(n => n.toString(16).padStart(2, "0")).join("");
    return str;
});
const data = {
    arch,
    css,
    warm,
    design: f("style.css"),
    shared: f("common.css"),
    screens,
    image: art("posters.png"),
    room: art("../pairing/ambient.png"),
};
const result = f("review.html")
    .replace("__ARCH__", arch)
    .replace("__DATA__", () => JSON.stringify(data).replaceAll("<", "\\u003c"));
const js = result.split("<script>")[1].split("</script>")[0];
new Function(js);
fs.writeFileSync("../Lichtsaal-Screen-Review.html", result);
