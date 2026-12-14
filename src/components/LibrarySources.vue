<template>
    <div class="settings-card">
        <div class="settings-title">
            <div>
                <h2>Library folders</h2>
                <p>Add or remove folders in the desktop app’s Library settings.</p>
            </div>
            <button type="button" class="button secondary" :disabled="busy" @click="load(true)">
                {{ busy ? "Checking…" : "Scan library" }}
            </button>
        </div>
        <template v-if="status">
            <div class="source">
                <strong>Managed storage</strong>
                <span class="badge" :class="status.managedOnline ? 'good' : 'warn'">
                    {{ status.managedOnline ? "Online" : "Offline" }}
                </span>
            </div>
            <div v-for="(source, i) in status.sources" :key="i" class="source">
                <strong>{{ source.kind === "movies" ? "Movies" : "TV Shows" }} · {{ i + 1 }}</strong>
                <span class="muted">{{ source.count }} {{ source.count === 1 ? "title" : "titles" }}</span>
                <span class="badge" :class="source.online ? 'good' : 'warn'">
                    {{ source.online ? "Online" : "Offline" }}
                </span>
            </div>
            <p v-if="status.scanned" class="muted" role="status">
                Last scan {{ new Date(status.scanned * 1000).toLocaleTimeString() }}
            </p>
        </template>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    </div>
</template>
<script setup>
import { onMounted, ref } from "vue";
import { request } from "../http.ts";

const emit = defineEmits(["scanned"]);
const status = ref(null);
const busy = ref(false);
const error = ref("");

async function load(scan) {
    if (busy.value) return;
    busy.value = true;
    error.value = "";
    try {
        if (scan) {
            await request("/api/kodi/scan", { method: "POST" });
            emit("scanned");
        }
        status.value = await request("/api/settings/library");
    } catch (e) {
        error.value = e.message;
    } finally {
        busy.value = false;
    }
}
onMounted(() => load(false));
</script>
<style scoped>
.source {
    display: flex;
    align-items: center;
    gap: 12px;
    font-size: 14px;
    padding: 8px 0;
}
.source strong {
    flex: 1;
}
button {
    flex-shrink: 0;
}
</style>
