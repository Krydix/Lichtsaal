<template>
    <div class="settings-card indexer-settings">
        <div class="settings-title">
            <div>
                <h2>Release indexers</h2>
                <p>Connect one or more Torznab-compatible indexers for manual release searches.</p>
            </div>
            <span class="badge" :class="enabledCount ? 'good' : ''">
                {{ enabledCount ? `${enabledCount} enabled` : "Setup required" }}
            </span>
        </div>

        <div v-if="indexers.length" class="indexer-list">
            <article v-for="indexer in indexers" :key="indexer.id" class="indexer-item">
                <div>
                    <strong>{{ indexer.name }}</strong>
                    <small>{{ indexer.baseUrl }} · {{ indexer.enabled ? "Enabled" : "Disabled" }}</small>
                </div>
                <span class="badge" :class="health[indexer.id]?.healthy ? 'good' : ''">
                    {{ healthLabel(indexer) }}
                </span>
                <div class="indexer-actions">
                    <button class="button secondary" :disabled="busy" @click="test(indexer)">Test</button>
                    <button class="button secondary" :disabled="busy" @click="edit(indexer)">Edit</button>
                    <button class="button secondary danger-button" :disabled="busy" @click="remove(indexer)">
                        Remove
                    </button>
                </div>
            </article>
        </div>

        <form class="indexer-form" @submit.prevent="save">
            <div class="field-row">
                <label class="field">
                    <span>Name</span>
                    <input v-model.trim="form.name" placeholder="My indexer" required />
                </label>
                <label class="field">
                    <span>Protocol</span>
                    <select v-model="form.type" disabled>
                        <option value="torznab">Torznab</option>
                    </select>
                </label>
            </div>
            <label class="field">
                <span>Torznab API URL</span>
                <input v-model.trim="form.baseUrl" type="url" placeholder="https://indexer.example/api" required />
            </label>
            <label class="field">
                <span>API key</span>
                <input
                    v-model.trim="form.apiKey"
                    type="password"
                    autocomplete="new-password"
                    :placeholder="editing?.hasApiKey ? 'Saved — leave blank to keep' : 'Optional when not required'"
                />
            </label>
            <label class="indexer-enabled">
                <input v-model="form.enabled" type="checkbox" />
                <span>Use this indexer for searches</span>
            </label>
            <div class="button-row">
                <button v-if="editing" class="button secondary" type="button" :disabled="busy" @click="resetForm">
                    Cancel editing
                </button>
                <button class="button primary" :disabled="busy || !form.name || !form.baseUrl">
                    {{ busy ? "Saving…" : editing ? "Save changes" : "Add indexer" }}
                </button>
            </div>
        </form>
        <p v-if="message" :class="messageError ? 'error-text' : 'success-text'">{{ message }}</p>
        <p class="settings-footnote">
            Credentials are sent only to the local Go backend and are never returned to this browser. Test verifies the
            Torznab capabilities endpoint without running a media search.
        </p>
    </div>
</template>

<script setup>
import { computed, onMounted, reactive, ref } from "vue";
import { api } from "../api.js";

const indexers = ref([]);
const health = ref({});
const editing = ref(null);
const busy = ref(false);
const message = ref("");
const messageError = ref(false);
const form = reactive({ name: "", type: "torznab", baseUrl: "", apiKey: "", enabled: true });
const enabledCount = computed(() => indexers.value.filter(indexer => indexer.enabled).length);

async function load() {
    try {
        const payload = await api.mediaIndexers();
        indexers.value = payload.items ?? [];
    } catch (error) {
        show(`Couldn’t load indexers. ${error.message}`, true);
    }
}

function edit(indexer) {
    editing.value = indexer;
    Object.assign(form, {
        name: indexer.name,
        type: indexer.type,
        baseUrl: indexer.baseUrl,
        apiKey: "",
        enabled: indexer.enabled,
    });
    message.value = "";
}

function resetForm() {
    editing.value = null;
    Object.assign(form, { name: "", type: "torznab", baseUrl: "", apiKey: "", enabled: true });
}

async function save() {
    busy.value = true;
    message.value = "";
    try {
        const payload = { ...form };
        if (editing.value) await api.updateMediaIndexer(editing.value.id, payload);
        else await api.createMediaIndexer(payload);
        const label = editing.value ? "updated" : "added";
        resetForm();
        await load();
        show(`Indexer ${label}. Test it before searching for releases.`);
    } catch (error) {
        show(`Couldn’t save the indexer. ${error.message}`, true);
    } finally {
        busy.value = false;
    }
}

async function test(indexer) {
    busy.value = true;
    message.value = "";
    try {
        const result = await api.testMediaIndexer(indexer.id);
        health.value = { ...health.value, [indexer.id]: result };
        show(
            result.healthy ? `${indexer.name} is reachable.` : `${indexer.name} failed: ${result.error}`,
            !result.healthy,
        );
    } catch (error) {
        show(`Couldn’t test ${indexer.name}. ${error.message}`, true);
    } finally {
        busy.value = false;
    }
}

async function remove(indexer) {
    if (!window.confirm(`Remove ${indexer.name}? Existing search history will be kept.`)) return;
    busy.value = true;
    try {
        await api.deleteMediaIndexer(indexer.id);
        if (editing.value?.id === indexer.id) resetForm();
        await load();
        show(`${indexer.name} removed.`);
    } catch (error) {
        show(`Couldn’t remove ${indexer.name}. ${error.message}`, true);
    } finally {
        busy.value = false;
    }
}

function healthLabel(indexer) {
    const result = health.value[indexer.id];
    if (!result) return indexer.hasApiKey ? "Key saved" : "Not tested";
    return result.healthy ? "Healthy" : "Failed";
}

function show(value, error = false) {
    message.value = value;
    messageError.value = error;
}

onMounted(load);
</script>
