import { h, defineComponent, ref, onMounted, onUnmounted } from "vue";
import UiIcon from "./UiIcon.js";
import { formatTime, formatVideoMeta } from "../format.js";
export default defineComponent({
    props: { items: { type: Array, default: () => [] }, loading: Boolean, rich: Boolean },
    emits: ["play", "queue", "download", "channel"],
    setup(props, { emit }) {
        const openMenu = ref(null);
        const closeMenus = () => (openMenu.value = null);
        onMounted(() => document.addEventListener("click", closeMenus));
        onUnmounted(() => document.removeEventListener("click", closeMenus));
        const action = (event, name, item) => {
            event.stopPropagation();
            openMenu.value = null;
            emit(name, item);
        };
        return () =>
            h(
                "div",
                { class: ["media-grid", { "rich-grid": props.rich }] },
                props.loading && !props.items.length
                    ? Array.from({ length: 8 }, (_, i) =>
                          h("div", { class: "media-card skeleton", key: i }, [
                              h("div", { class: "thumb" }),
                              h("div", { class: "line" }),
                              h("div", { class: "line short" }),
                          ]),
                      )
                    : props.items.map((item, index) =>
                          h("article", { class: "media-card", key: item.id, "data-tv-index": index }, [
                              h(
                                  "button",
                                  {
                                      class: "thumbnail-button",
                                      onClick: () => emit("play", item),
                                      "aria-label": `Play ${item.title}`,
                                  },
                                  [
                                      h("img", { src: item.thumbnail, alt: "", loading: "lazy" }),
                                      h("span", { class: "play-overlay" }, h(UiIcon, { name: "play", class: "solid" })),
                                      item.duration ? h("small", formatTime(item.duration)) : null,
                                  ],
                              ),
                              h(
                                  "button",
                                  {
                                      class: "quick-queue",
                                      "aria-label": `Add ${item.title} to queue`,
                                      onClick: event => action(event, "queue", item),
                                  },
                                  h(UiIcon, { name: "add" }),
                              ),
                              h("div", { class: "media-copy" }, [
                                  h("div", { class: "media-details" }, [
                                      h("h3", item.title),
                                      h(
                                          "button",
                                          {
                                              class: "channel-link",
                                              disabled: !item.channelId,
                                              onClick: () => emit("channel", item),
                                          },
                                          item.channelName || "YouTube",
                                      ),
                                      props.rich ? h("p", { class: "video-meta" }, formatVideoMeta(item)) : null,
                                  ]),
                                  h("div", { class: "card-menu" }, [
                                      h(
                                          "button",
                                          {
                                              class: "menu-trigger",
                                              "aria-label": `More actions for ${item.title}`,
                                              "aria-expanded": openMenu.value === item.id,
                                              onClick: event => {
                                                  event.stopPropagation();
                                                  openMenu.value = openMenu.value === item.id ? null : item.id;
                                              },
                                          },
                                          h(UiIcon, { name: "more" }),
                                      ),
                                      openMenu.value === item.id
                                          ? h(
                                                "div",
                                                { class: "action-menu", onClick: event => event.stopPropagation() },
                                                [
                                                    h("button", { onClick: event => action(event, "download", item) }, [
                                                        h(UiIcon, { name: "download" }),
                                                        "Download to phone",
                                                    ]),
                                                ],
                                            )
                                          : null,
                                  ]),
                              ]),
                          ]),
                      ),
            );
    },
});
