import { h, defineComponent, ref, onMounted, onUnmounted } from "vue";
import QueueButton from "./QueueButton.vue";
import UiIcon from "./UiIcon.js";
import { formatTime, formatVideoMeta } from "../format.js";
export default defineComponent({
    props: {
        status: { type: Object, required: true },
        items: { type: Array, default: () => [] },
        loading: Boolean,
        rich: Boolean,
    },
    emits: ["play", "queue", "next", "share", "download", "channel"],
    setup(props, { emit }) {
        const openMenu = ref(null),
            above = ref(false);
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
                                      props.status.progress[item.id]
                                          ? h("i", {
                                                class: "mini-progress",
                                                style: { width: props.status.progress[item.id] + "%" },
                                            })
                                          : null,
                                  ],
                              ),
                              h(QueueButton, {
                                  class: "quick-queue",
                                  item,
                                  status: props.status,
                                  onAdd: () => emit("queue", item),
                              }),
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
                                      item.startSeconds
                                          ? h("p", { class: "video-meta" }, "From " + formatTime(item.startSeconds))
                                          : null,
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
                                                  above.value =
                                                      event.currentTarget?.getBoundingClientRect?.().top > 250;
                                                  openMenu.value = openMenu.value === item.id ? null : item.id;
                                              },
                                          },
                                          h(UiIcon, { name: "more" }),
                                      ),
                                      openMenu.value === item.id
                                          ? h(
                                                "div",
                                                {
                                                    class: ["action-menu", { above: above.value }],
                                                    onClick: event => event.stopPropagation(),
                                                },
                                                [
                                                    props.status.playing !== item.id && props.status.next !== item.id
                                                        ? h(
                                                              "button",
                                                              { onClick: event => action(event, "next", item) },
                                                              [h(UiIcon, { name: "next" }), "Play next"],
                                                          )
                                                        : null,
                                                    h("button", { onClick: event => action(event, "share", item) }, [
                                                        h(UiIcon, { name: "share" }),
                                                        "Share",
                                                    ]),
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
