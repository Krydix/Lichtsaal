import { h, defineComponent } from "vue";
const iconPaths = {
    tv: "M4 7.5h16v11H4z M9 4l3 3.5L15 4",
    play: "M9 6l8 6-8 6z",
    discover: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M15.5 8.5l-2 5-5 2 2-5z",
    pause: "M9 7v10 M15 7v10",
    settings:
        "M12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z M12 3v2 M12 19v2 M3 12h2 M19 12h2 M5.6 5.6 7 7 M17 17l1.4 1.4 M18.4 5.6 17 7 M7 17l-1.4 1.4",
    "chevron-up": "M6 15l6-6 6 6",
    "chevron-down": "M6 9l6 6 6-6",
    "chevron-left": "M15 6l-6 6 6 6",
    "chevron-right": "M9 6l6 6-6 6",
    previous: "M7 6v12 M18 7l-8 5 8 5z",
    next: "M17 6v12 M6 7l8 5-8 5z",
    rewind: "M11 8l-6 4 6 4z M19 8l-6 4 6 4z",
    forward: "M13 8l6 4-6 4z M5 8l6 4-6 4z",
    home: "M4 11l8-7 8 7v9h-6v-6h-4v6H4z",
    back: "M9 7l-5 5 5 5 M5 12h9a5 5 0 0 1 5 5",
    info: "M12 11v6 M12 7.5v.1 M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z",
    osd: "M4 5h16v14H4z M7 9h10 M7 13h6 M7 16h4",
    keyboard: "M3 7h18v11H3z M6 10h.1 M9 10h.1 M12 10h.1 M15 10h.1 M18 10h.1 M7 14h10",
    history: "M4 5v5h5 M4 10a8 8 0 1 1 1 7 M12 8v5l3 2",
    share: "M12 15V3 M8 7l4-4 4 4 M7 10H4v11h16V10h-3",
    search: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14z M16.5 16.5 20 20",
    queue: "M4 7h11 M4 12h11 M4 17h7 M16 14l5 3-5 3z",
    add: "M12 5v14 M5 12h14",
    remote: "M8 3h8v18H8z M12 7.5v.1 M12 12v.1 M12 16v.1",
    download: "M12 4v11 M7 11l5 5 5-5 M5 20h14",
    film: "M4 5h16v14H4z M8 5v14 M16 5v14 M4 9.5h4 M4 14.5h4 M16 9.5h4 M16 14.5h4",
    library: "M5 4v16 M9.5 4v16 M13.5 5.5l5 13.5",
    volume: "M4 10v4h4l5 4V6L8 10z M16 9a4 4 0 0 1 0 6 M18 6a8 8 0 0 1 0 12",
    mute: "M4 10v4h4l5 4V6L8 10z M16.5 9.5l5 5 M21.5 9.5l-5 5",
    menu: "M4 7h16 M4 12h16 M4 17h16",
    close: "M6 6l12 12 M18 6 6 18",
    stop: "M7 7h10v10H7z",
    more: "M12 5.5v.1 M12 12v.1 M12 18.5v.1",
    minus: "M5 12h14",
    check: "M5 12.5l4.5 4.5L19 7.5",
    grid: "M4 4h7v7H4z M13 4h7v7h-7z M4 13h7v7H4z M13 13h7v7h-7z",
    rows: "M4 4h16v6H4z M4 14h16v6H4z",
    refresh: "M20 12a8 8 0 1 1-2.34-5.66L20 8.68 M20 4v4.68h-4.68",
    replay: "M9 6h3a7 7 0 1 1-7 7 M12 3 9 6l3 3",
    skip: "M15 6h-3a7 7 0 1 0 7 7 M12 3l3 3-3 3",
};
export default defineComponent({
    props: { name: { type: String, required: true }, label: { type: String, default: "" } },
    setup(props) {
        return () =>
            h("svg", { class: "ui-icon", viewBox: "0 0 24 24", "aria-hidden": "true" }, [
                h("path", { d: iconPaths[props.name] || iconPaths.info }),
                props.label ? h("text", { x: 12, y: 15.4, "text-anchor": "middle" }, props.label) : null,
            ]);
    },
});
