import { createApp } from "vue";
import App from "./RemoteRoot.vue";
import "./styles.css";
import { watchForNewRemote } from "./stores/freshness.ts";

createApp(App).mount("#app");

watchForNewRemote();
