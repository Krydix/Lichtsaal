<template>
    <div v-if="preferences" class="language-settings">
        <div v-for="row in rows" :key="row.key" class="language-row">
            <span>{{ row.label }}</span>
            <ChoicePicker
                :label="row.label"
                :options="row.choices"
                :model-value="preferences[row.key]"
                :disabled="saving"
                @update:model-value="value => save(row.key, value)"
            />
        </div>
        <p class="muted">
            Applies to the next movie or episode on this TV.
            <template v-if="preferences.subtitles === 'automatic'"
                >Automatic shows subtitles when the audio language differs, plus translations for foreign
                dialogue.</template
            >
        </p>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
</template>
<script setup>
import { computed, onMounted, ref } from "vue";
import { request } from "../http.ts";
import ChoicePicker from "./ChoicePicker.vue";
const endpoint = "/api/settings/languages";
const preferences = ref(null),
    choices = ref([]),
    saving = ref(false),
    error = ref("");
const modes = [
    { value: "off", label: "Off" },
    { value: "automatic", label: "Automatic" },
    { value: "always", label: "Always" },
];
const rows = computed(() => [
    { key: "audio", label: "Audio language", choices: [{ value: "original", label: "Original" }, ...choices.value] },
    { key: "subtitles", label: "Subtitles", choices: modes },
    ...(preferences.value?.subtitles === "off"
        ? []
        : [{ key: "subtitleLanguage", label: "Subtitle language", choices: choices.value }]),
]);
onMounted(async () => {
    try {
        const { preferences: defaults, codes } = await request(endpoint);
        if (!defaults) return;
        const names = new Intl.DisplayNames(["en"], { type: "language" });
        const priority = ["en", "de"];
        const rank = code => (priority.includes(code) ? priority.indexOf(code) : priority.length);
        choices.value = codes
            .map(value => ({ value, label: names.of(value) }))
            .sort((a, b) => rank(a.value) - rank(b.value) || a.label.localeCompare(b.label, "en"));
        preferences.value = defaults;
    } catch (e) {
        error.value = e.message;
    }
});
async function save(key, value) {
    saving.value = true;
    error.value = "";
    try {
        const result = await request(endpoint, {
            method: "PUT",
            body: JSON.stringify({ ...preferences.value, [key]: value }),
        });
        preferences.value = result.preferences;
    } catch (e) {
        error.value = e.message;
    } finally {
        saving.value = false;
    }
}
</script>
<style scoped>
.language-settings {
    display: grid;
    gap: 8px;
    margin-block: 16px;
}
.language-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.08fr);
    align-items: center;
    gap: 10px;
    font-size: 14px;
    font-weight: 600;
}
.language-settings .muted {
    font-size: 13px;
    margin: 0;
    line-height: 1.45;
}
</style>
