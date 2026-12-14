<template>
    <App v-if="identity.paired" />
    <section v-else-if="problem" class="page empty-state">
        <h2>Cannot reach Lichtsaal</h2>
        <p>{{ problem }}</p>
        <button class="button primary" @click="connect">Try again</button>
    </section>
    <PairDevice v-else-if="ready" />
    <p v-else class="empty-state" role="status">Connecting to Lichtsaal…</p>
</template>
<script setup>
import { ref, onMounted, onUnmounted } from "vue";
import App from "./App.vue";
import PairDevice from "./components/PairDevice.vue";
import { checkPairing, identity } from "./stores/pairing.ts";
const ready = ref(false),
    problem = ref("");
async function connect() {
    problem.value = "";
    try {
        await checkPairing();
        ready.value = true;
    } catch (error) {
        problem.value = error.message;
    }
}
function unpair() {
    identity.value = { paired: false, admin: false };
}
onMounted(() => {
    window.addEventListener("pairing-required", unpair);
    void connect();
});
onUnmounted(() => window.removeEventListener("pairing-required", unpair));
</script>
