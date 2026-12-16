<template>
    <div class="settings-card indexer-settings">
        <div class="settings-title">
            <div>
                <h2>Release sources</h2>
                <p>
                    Where releases are searched. The built-in sources need no setup and are only reached through the
                    VPN.
                </p>
            </div>
            <span class="badge" :class="enabledCount ? 'good' : 'warn'">
                {{ enabledCount ? `${enabledCount} enabled` : "None enabled" }}
            </span>
        </div>

        <div class="release-picker">
            <div>
                <strong>Who picks the release</strong>
                <small>{{
                    releasePicker === "manual"
                        ? "You choose from the list of releases for every request."
                        : "Lichtsaal downloads the release with the best balance of quality and seeders."
                }}</small>
            </div>
            <div class="segmented" role="tablist" aria-label="Who picks the release">
                <button
                    v-for="choice in pickerChoices"
                    :key="choice.value"
                    type="button"
                    role="tab"
                    :aria-selected="releasePicker === choice.value"
                    :class="{ active: releasePicker === choice.value }"
                    :disabled="busy"
                    @click="choosePicker(choice.value)"
                >
                    {{ choice.label }}
                </button>
            </div>
        </div>

        <div class="indexer-list">
            <article v-for="indexer in indexers" :key="indexer.id" class="indexer-item">
                <label v-if="isBuiltin(indexer)" class="switch" :title="indexer.enabled ? 'Turn off' : 'Turn on'">
                    <input
                        type="checkbox"
                        :checked="indexer.enabled"
                        :disabled="busy"
                        :aria-label="`Use ${indexer.name}`"
                        @change="toggle(indexer, $event.target.checked)"
                    />
                    <span />
                </label>
                <div>
                    <strong>{{ indexer.name }}</strong>
                    <small>{{ subtitle(indexer) }}</small>
                </div>
                <span v-if="health[indexer.id]" class="badge" :class="health[indexer.id].healthy ? 'good' : 'bad'">
                    {{ health[indexer.id].healthy ? "Reachable" : "Failed" }}
                </span>
                <div class="indexer-actions">
                    <button class="button secondary small" :disabled="busy" @click="test(indexer)">Test</button>
                    <template v-if="!isBuiltin(indexer)">
                        <button class="button secondary small" :disabled="busy" @click="edit(indexer)">Edit</button>
                        <button class="button secondary small danger-button" :disabled="busy" @click="remove(indexer)">
                            Remove
                        </button>
                    </template>
                </div>
            </article>
        </div>
        <p v-if="message" :class="messageError ? 'error-text' : 'success-text'">{{ message }}</p>

        <details ref="formDetails" class="indexer-custom">
            <summary>{{ editing ? `Edit ${editing.name}` : "Add your own Torznab indexer" }}</summary>
            <form class="indexer-form" @submit.prevent="save">
                <label class="field">
                    <span>Name</span>
                    <input v-model.trim="form.name" placeholder="My indexer" required />
                </label>
                <label class="field">
                    <span>Torznab API URL</span>
                    <input v-model.trim="form.baseUrl" type="url" placeholder="https://indexer.example/api" required />
                </label>
                <label class="field">
                    <span>API key <em>optional</em></span>
                    <input
                        v-model.trim="form.apiKey"
                        type="password"
                        autocomplete="new-password"
                        :placeholder="editing?.hasApiKey ? 'Saved — leave blank to keep' : ''"
                    />
                    <small class="field-hint">Stays on this computer and is never shown again.</small>
                </label>
                <label class="indexer-enabled">
                    <input v-model="form.enabled" type="checkbox" />
                    <span>Use this indexer for searches</span>
                </label>
                <div class="button-row">
                    <button v-if="editing" class="button secondary" type="button" :disabled="busy" @click="resetForm">
                        Cancel
                    </button>
                    <button class="button primary" :disabled="busy || !form.name || !form.baseUrl">
                        {{ busy ? "Saving…" : editing ? "Save changes" : "Add indexer" }}
                    </button>
                </div>
            </form>
        </details>
    </div>
</template>

<script setup>
import { computed, onMounted, reactive, ref } from "vue";
import { api } from "../api.js";

const indexers = ref([]);
const health = ref({});
const editing = ref(null);
const formDetails = ref(null);
const busy = ref(false);
const message = ref("");
const messageError = ref(false);
const form = reactive({ name: "", type: "torznab", baseUrl: "", apiKey: "", enabled: true });
const enabledCount = computed(() => indexers.value.filter(indexer => indexer.enabled).length);

const pickerChoices = [
    { value: "auto", label: "Automatic" },
    { value: "manual", label: "I choose" },
];
const releasePicker = ref("auto");

async function load() {
    try {
        const payload = await api.mediaIndexers();
        indexers.value = payload.items ?? [];
    } catch (error) {
        show(`Couldn’t load indexers. ${error.message}`, true);
    }
    try {
        releasePicker.value = (await api.downloadSettings()).releasePicker ?? "auto";
    } catch {
        // Older servers always let the person choose.
        releasePicker.value = "manual";
    }
}

async function choosePicker(value) {
    if (busy.value || value === releasePicker.value) return;
    busy.value = true;
    try {
        releasePicker.value = (await api.saveDownloadSettings({ releasePicker: value })).releasePicker;
    } catch (error) {
        show(`Couldn’t change who picks releases. ${error.message}`, true);
    } finally {
        busy.value = false;
    }
}

const isBuiltin = indexer => indexer.type === "builtin";

function subtitle(indexer) {
    const state = indexer.enabled ? "On" : "Off";
    return isBuiltin(indexer) ? `Built in · ${state}` : `${indexer.baseUrl} · ${state}`;
}

async function toggle(indexer, enabled) {
    busy.value = true;
    message.value = "";
    try {
        await api.setBuiltinIndexer(indexer.id, enabled);
        await load();
    } catch (error) {
        await load();
        show(`Couldn’t change ${indexer.name}. ${error.message}`, true);
    } finally {
        busy.value = false;
    }
}

function edit(indexer) {
    if (formDetails.value) formDetails.value.open = true;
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
        show(`Indexer ${label}.`);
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

function show(value, error = false) {
    message.value = value;
    messageError.value = error;
}

onMounted(load);
</script>
