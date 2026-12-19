<template>
    <div>
        <h1>Settings</h1>
        <p v-if="identity.nativeSettings" class="settings-card">
            Configure Kodi, YouTube, metadata and downloads in the desktop app’s Settings. Credentials stay off the
            remote.
        </p>
        <nav v-else class="settings-links" aria-label="Settings categories">
            <button v-for="(label, id) in categories" :key="id" @click="scrollSettings(id)">{{ label }}</button>
        </nav>
        <div id="devices" class="settings-card">
            <div class="settings-title">
                <div>
                    <h2>Player and devices</h2>
                    <p>Where videos play. The built-in player needs no setup.</p>
                </div>
                <span class="badge" :class="playerReady ? 'good' : 'warn'">{{
                    playerReady ? "Ready" : "Not ready"
                }}</span>
            </div>
            <div class="segmented" role="tablist" aria-label="Player">
                <button
                    type="button"
                    role="tab"
                    :aria-selected="playerInfo.player === 'builtin' && !kodiSetup"
                    :class="{ active: playerInfo.player === 'builtin' && !kodiSetup }"
                    :disabled="!playerInfo.builtinAvailable"
                    @click="
                        kodiSetup = false;
                        $emit('choose-player', 'builtin');
                    "
                >
                    Built-in player
                </button>
                <button
                    type="button"
                    role="tab"
                    :aria-selected="showKodi"
                    :class="{ active: showKodi }"
                    @click="chooseKodi"
                >
                    Kodi
                </button>
            </div>
            <p v-if="playerInfo.player === 'builtin' && !kodiSetup" class="muted player-hint">
                {{
                    playerInfo.screenAttached
                        ? "Videos play in the Lichtsaal window on this computer."
                        : "Open the Lichtsaal app on this computer to play videos. The library and downloads work without it."
                }}
            </p>
            <PlaybackLanguages />
            <PlayerOptions v-if="!kodiRemote" quality />
            <p v-if="playerError" class="error-text">{{ playerError }}</p>
            <p v-if="kodiSetup" class="muted player-hint">
                {{
                    identity.nativeSettings
                        ? "Configure Kodi in the Lichtsaal app on this computer first."
                        : "Set up Kodi first. Lichtsaal switches to it once the settings are saved."
                }}
            </p>
            <template v-if="showKodi && !identity.nativeSettings">
                <div class="discovery-row">
                    <div>
                        <strong>Find Kodi automatically</strong
                        ><span>Uses Kodi Zeroconf announcements, then checks known LAN devices on standard ports.</span>
                    </div>
                    <button class="button secondary" :disabled="discovering" @click="discoverKodi">
                        {{ discovering ? "Searching…" : "Find devices" }}
                    </button>
                </div>
                <div v-if="discoveredDevices.length" class="device-list">
                    <button v-for="device in discoveredDevices" :key="device.address" @click="selectKodi(device)">
                        <span class="device-icon"><UiIcon name="tv" /></span
                        ><span
                            ><strong>{{ device.name || device.host }}</strong
                            ><small
                                >{{ device.address }} · {{ device.source
                                }}<template v-if="device.requiresAuth"> · password required</template></small
                            ></span
                        ><span>Use</span>
                    </button>
                </div>
                <p v-else-if="discoveryComplete" class="muted">
                    No Kodi device answered. Make sure HTTP control and Zeroconf announcements are enabled in Kodi, then
                    try again.
                </p>
                <label class="field"
                    ><span>Address</span
                    ><input v-model="kodiForm.address" placeholder="http://192.168.1.50:8080/jsonrpc"
                /></label>
                <div class="field-row">
                    <label class="field"
                        ><span>Username</span><input v-model="kodiForm.username" autocomplete="username" /></label
                    ><label class="field"
                        ><span>Password</span
                        ><input
                            v-model="kodiForm.password"
                            type="password"
                            autocomplete="current-password"
                            :placeholder="status?.kodi?.passwordConfigured ? 'Saved — leave blank to keep' : ''"
                    /></label>
                </div>
                <div class="button-row">
                    <button class="button secondary" :disabled="saving" @click="testKodi">Test connection</button
                    ><button class="button primary" :disabled="saving" @click="saveKodi">Save Kodi</button>
                </div>
                <p v-if="settingsMessage" :class="settingsError ? 'error-text' : 'success-text'">
                    {{ settingsMessage }}
                </p>
                <details>
                    <summary>Kodi not found?</summary>
                    <p>
                        On Kodi, open Settings → Services → Control, enable HTTP control, and enter the address shown by
                        Kodi. This is the only Kodi-side setup required.
                    </p>
                </details>
            </template>
        </div>
        <div v-if="!identity.nativeSettings" id="account" class="settings-card">
            <div class="settings-title">
                <div>
                    <h2>YouTube account</h2>
                    <p>Loads videos as you and personalizes Home.</p>
                </div>
                <span class="badge" :class="status?.account?.connected ? 'good' : ''">{{
                    status?.account?.connected ? "Connected" : "Optional"
                }}</span>
            </div>
            <template v-if="status?.account?.connected">
                <p class="muted">
                    Connected as {{ status.account.label || "local YouTube session" }}. Your session remains on this
                    computer.
                </p>
                <div class="button-row">
                    <button class="button secondary" :disabled="accountBusy" @click="disconnectAccount">
                        Disconnect YouTube
                    </button>
                </div>
            </template>
            <template v-else>
                <template v-if="importBrowsers.length">
                    <p class="muted">
                        Use the YouTube sign-in of a browser on this computer. Videos then load as your account, which
                        avoids YouTube's "not a bot" refusals, and Home becomes personal.
                    </p>
                    <div class="button-row">
                        <button
                            v-for="browser in importBrowsers"
                            :key="browser.id"
                            class="button primary"
                            :disabled="accountBusy"
                            @click="importAccount(browser)"
                        >
                            {{ accountBusy ? "Connecting…" : `Use my ${browser.name} sign-in` }}
                        </button>
                    </div>
                    <p class="muted small">
                        Only YouTube and Google cookies are read and they stay on this computer. Chrome asks for your
                        Mac password once to unlock them; Firefox does not.
                    </p>
                </template>
                <p class="muted">
                    {{ importBrowsers.length ? "Or sign in" : "Sign in" }} in a separate Chrome window on this computer,
                    then return here and finish connecting.
                </p>
                <div v-if="browserAuth.ready" class="browser-instructions">
                    <strong>Chrome is open</strong
                    ><span>Complete the YouTube sign-in in that window, then select Finish connecting.</span>
                </div>
                <p v-else-if="!browserAuth.supported && browserChecked" class="error-text">
                    Chrome or Chromium was not found on the Lichtsaal computer. Install it or set
                    <code>YOUTUBE_BROWSER_EXECUTABLE</code>.
                </p>
                <div class="button-row">
                    <button
                        v-if="browserAuth.ready"
                        class="button secondary"
                        :disabled="accountBusy"
                        @click="stopAccountBrowser"
                    >
                        Close Chrome
                    </button>
                    <button
                        v-if="!browserAuth.ready"
                        class="button primary"
                        :disabled="accountBusy || (!browserAuth.supported && browserChecked)"
                        @click="startAccountBrowser"
                    >
                        {{ accountBusy ? "Opening…" : "Open YouTube sign-in" }}
                    </button>
                    <button v-else class="button primary" :disabled="accountBusy" @click="completeAccountBrowser">
                        {{ accountBusy ? "Connecting…" : "Finish connecting" }}
                    </button>
                </div>
            </template>
            <p v-if="accountMessage" :class="accountError ? 'error-text' : 'success-text'">
                {{ accountMessage }}
            </p>
        </div>

        <div id="library">
            <LibrarySources v-if="!kodiRemote" @scanned="emit('scanned')" />
        </div>
        <template v-if="!identity.nativeSettings"
            ><div class="settings-card">
                <div class="settings-title">
                    <div>
                        <h2>Library · TMDB</h2>
                        <p>
                            Movie and TV search already works without setup. Adding a free TMDB token gives richer
                            descriptions and artwork.
                        </p>
                    </div>
                    <span class="badge" :class="tmdbSettings.configured ? 'good' : ''">{{
                        tmdbSettings.configured ? (tmdbSettings.managed ? "Managed" : "Connected") : "Optional"
                    }}</span>
                </div>
                <details class="setup-guide">
                    <summary>How to get a free API Read Access Token</summary>
                    <ol>
                        <li>
                            Open
                            <a href="https://www.themoviedb.org/settings/api" target="_blank" rel="noreferrer noopener"
                                >TMDB API settings ↗</a
                            >
                            and sign in or create an account.
                        </li>
                        <li>
                            Request a developer API key. For the application URL any address works, for example
                            <code>http://localhost</code>; describe it as a personal media library.
                        </li>
                        <li>Copy the long <strong>API Read Access Token</strong>, not the shorter v3 API key.</li>
                    </ol>
                </details>
                <template v-if="tmdbSettings.managed">
                    <p class="muted">
                        TMDB is configured by <code>TMDB_API_TOKEN</code>. Change that variable and restart Lichtsaal to
                        replace it.
                    </p>
                </template>
                <template v-else>
                    <label class="field"
                        ><span>API Read Access Token</span
                        ><input
                            v-model.trim="tmdbToken"
                            type="password"
                            autocomplete="new-password"
                            :placeholder="tmdbSettings.configured ? 'Saved — paste a new token to replace' : 'eyJ…'"
                    /></label>
                </template>
                <div class="button-row">
                    <button
                        v-if="tmdbSettings.configured"
                        class="button secondary"
                        :disabled="tmdbBusy"
                        @click="testTmdb"
                    >
                        Test connection
                    </button>
                    <button
                        v-if="tmdbSettings.configured && !tmdbSettings.managed"
                        class="button secondary danger-button"
                        :disabled="tmdbBusy"
                        @click="removeTmdb"
                    >
                        Remove
                    </button>
                    <button
                        v-if="!tmdbSettings.managed"
                        class="button primary"
                        :disabled="tmdbBusy || !tmdbToken"
                        @click="saveTmdb"
                    >
                        {{ tmdbBusy ? "Checking…" : "Save and verify" }}
                    </button>
                </div>
                <p v-if="tmdbMessage" :class="tmdbError ? 'error-text' : 'success-text'">{{ tmdbMessage }}</p>
                <p class="settings-footnote">
                    The token stays on this computer, is never shown again, and is used only for TMDB requests. TMDB is
                    free for non-commercial use with attribution.
                </p>
            </div>
            <section id="vpn"><VPNSettings /></section>
            <section id="sources"><IndexerSettings /></section
        ></template>
        <div id="advanced" class="settings-card">
            <h2>Advanced</h2>
            <p>
                {{ playerLabel }} · {{ kodiRemote ? "Kodi" : "Built-in" }} ·
                {{ offline ? "Disconnected" : "Connected" }}
            </p>
            <p class="muted">
                Household and owner access lasts 90 days. Guest access ends on restart or after 12 hours. Restart the
                server to change the pairing codes.
            </p>
            <div class="button-row">
                <button class="button secondary" @click="forgetDevice(false)">Forget this device</button>
                <button class="button secondary" @click="forgetDevice(true)">Forget other devices</button>
            </div>
        </div>
    </div>
</template>
<script setup>
import { computed, onMounted, ref, watch } from "vue";
import { api } from "../api.js";
import { forget, identity } from "../stores/pairing.ts";
import UiIcon from "./UiIcon.js";
import LibrarySources from "./LibrarySources.vue";
import PlaybackLanguages from "./PlaybackLanguages.vue";
import PlayerOptions from "./PlayerOptions.vue";
import IndexerSettings from "./IndexerSettings.vue";
import VPNSettings from "./VPNSettings.vue";

const props = defineProps({
    status: { type: Object, default: null },
    playerInfo: { type: Object, required: true },
    playerLabel: { type: String, required: true },
    playerReady: Boolean,
    offline: Boolean,
    kodiRemote: Boolean,
    playerError: { type: String, default: "" },
    focusVpn: Boolean,
});
const emit = defineEmits(["choose-player", "notify", "refresh", "reload-home", "scanned"]);
const kodiForm = ref({ address: "", username: "", password: "" });
// Kodi only becomes the player once it is configured; until then its tab opens the setup.
const kodiSetup = ref(false);
const kodiConfigured = computed(() => props.playerInfo.kodiConfigured !== false);
const showKodi = computed(() => props.playerInfo.player === "kodi" || kodiSetup.value);
function chooseKodi() {
    if (kodiConfigured.value || !props.playerInfo.builtinAvailable) emit("choose-player", "kodi");
    else kodiSetup.value = true;
}
const settingsMessage = ref("");
const settingsError = ref(false);
const saving = ref(false);
const tmdbSettings = ref({ configured: false, managed: false, source: "none" });
const tmdbToken = ref("");
const tmdbBusy = ref(false);
const tmdbMessage = ref("");
const tmdbError = ref(false);
const discovering = ref(false);
const discoveryComplete = ref(false);
const discoveredDevices = ref([]);
const browserAuth = ref({ supported: true, ready: false });
const browserChecked = ref(false);
const importBrowsers = ref([]);
const accountBusy = ref(false);
const accountMessage = ref("");
const accountError = ref(false);
const categories = {
    devices: "Player",
    account: "YouTube",
    library: "Library",
    vpn: "Downloads & VPN",
    sources: "Sources",
    advanced: "Advanced",
};
function scrollSettings(id) {
    document.getElementById(id)?.scrollIntoView({ block: "start" });
}
async function forgetDevice(others) {
    if (others && !window.confirm("Remove access for every other paired device?")) return;
    try {
        await forget(others);
        if (others) emit("notify", "Other devices removed");
    } catch (e) {
        emit("notify", e.message, true);
    }
}
async function testKodi() {
    saving.value = true;
    settingsMessage.value = "";
    try {
        await api.testKodi(kodiForm.value);
        settingsError.value = false;
        settingsMessage.value = "Kodi responded successfully.";
    } catch (error) {
        settingsError.value = true;
        settingsMessage.value = error.message;
    } finally {
        saving.value = false;
    }
}
async function saveKodi() {
    saving.value = true;
    settingsMessage.value = "";
    try {
        await api.saveKodi(kodiForm.value);
        settingsError.value = false;
        settingsMessage.value = "Kodi settings saved locally.";
        if (kodiSetup.value) {
            kodiSetup.value = false;
            emit("choose-player", "kodi");
        }
        emit("refresh");
    } catch (error) {
        settingsError.value = true;
        settingsMessage.value = error.message;
    } finally {
        saving.value = false;
    }
}
async function refreshTmdbSettings() {
    try {
        tmdbSettings.value = await api.tmdbSettings();
    } catch (error) {
        tmdbError.value = true;
        tmdbMessage.value = error.message;
    }
}
async function saveTmdb() {
    if (!tmdbToken.value) return;
    tmdbBusy.value = true;
    tmdbMessage.value = "";
    try {
        tmdbSettings.value = await api.saveTmdbSettings(tmdbToken.value);
        tmdbToken.value = "";
        tmdbError.value = false;
        tmdbMessage.value = "TMDB connected. Descriptions and artwork now come from TMDB.";
    } catch (error) {
        tmdbError.value = true;
        tmdbMessage.value = error.message;
    } finally {
        tmdbBusy.value = false;
    }
}
async function testTmdb() {
    tmdbBusy.value = true;
    tmdbMessage.value = "";
    try {
        tmdbSettings.value = await api.testTmdbSettings();
        tmdbError.value = false;
        tmdbMessage.value = "TMDB responded successfully.";
    } catch (error) {
        tmdbError.value = true;
        tmdbMessage.value = error.message;
    } finally {
        tmdbBusy.value = false;
    }
}
async function removeTmdb() {
    if (!window.confirm("Remove the saved TMDB token? Search keeps working with the built-in catalog.")) return;
    tmdbBusy.value = true;
    tmdbMessage.value = "";
    try {
        tmdbSettings.value = await api.removeTmdbSettings();
        tmdbToken.value = "";
        tmdbError.value = false;
        tmdbMessage.value = "TMDB token removed.";
    } catch (error) {
        tmdbError.value = true;
        tmdbMessage.value = error.message;
    } finally {
        tmdbBusy.value = false;
    }
}
async function discoverKodi() {
    discovering.value = true;
    discoveryComplete.value = false;
    settingsMessage.value = "";
    try {
        discoveredDevices.value = (await api.discoverKodi()).devices;
        discoveryComplete.value = true;
        if (discoveredDevices.value.length === 1) selectKodi(discoveredDevices.value[0]);
    } catch (error) {
        settingsError.value = true;
        settingsMessage.value = error.message;
    } finally {
        discovering.value = false;
    }
}
function selectKodi(device) {
    kodiForm.value.address = device.address;
    settingsError.value = false;
    settingsMessage.value = `${device.name || device.host} selected. Test the connection, then save it.`;
}
async function importAccount(browser) {
    accountBusy.value = true;
    accountError.value = false;
    accountMessage.value = `Reading your YouTube sign-in from ${browser.name}…`;
    try {
        await api.importAccount(browser.id);
        accountMessage.value = "YouTube connected. Videos now load as your account.";
        emit("refresh");
        emit("reload-home");
        await Promise.all([refreshBrowserAuth()]);
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
async function refreshBrowserAuth() {
    api.accountImportOptions()
        .then(options => (importBrowsers.value = options.browsers ?? []))
        .catch(() => {});
    try {
        browserAuth.value = await api.browserAuth();
        browserChecked.value = true;
    } catch (error) {
        browserChecked.value = true;
        browserAuth.value = { supported: false, ready: false };
        accountError.value = true;
        accountMessage.value = error.message;
    }
}
async function startAccountBrowser() {
    accountBusy.value = true;
    accountMessage.value = "";
    try {
        await api.startBrowserAuth();
        accountError.value = false;
        accountMessage.value = "Chrome is opening on the Lichtsaal computer.";
        await new Promise(resolve => setTimeout(resolve, 900));
        await refreshBrowserAuth();
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
async function completeAccountBrowser() {
    accountBusy.value = true;
    accountMessage.value = "";
    try {
        await api.completeBrowserAuth();
        accountError.value = false;
        accountMessage.value = "YouTube connected. Your personalized Home feed is ready.";
        emit("refresh");
        emit("reload-home");
        await Promise.all([refreshBrowserAuth(), refreshTmdbSettings()]);
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
async function stopAccountBrowser() {
    accountBusy.value = true;
    try {
        await api.stopBrowserAuth();
        await refreshBrowserAuth();
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}
async function disconnectAccount() {
    accountBusy.value = true;
    accountMessage.value = "";
    try {
        await api.disconnectYouTube();
        accountError.value = false;
        accountMessage.value = "YouTube disconnected and the imported session was removed.";
        emit("refresh");
        emit("reload-home");
        await Promise.all([refreshBrowserAuth()]);
    } catch (error) {
        accountError.value = true;
        accountMessage.value = error.message;
    } finally {
        accountBusy.value = false;
    }
}

watch(
    () => props.status?.kodi,
    config => {
        if (config && !kodiForm.value.address)
            kodiForm.value = { address: config.address ?? "", username: config.username ?? "", password: "" };
    },
    { immediate: true },
);
onMounted(() => {
    if (identity.value.nativeSettings) return;
    void refreshBrowserAuth();
    void refreshTmdbSettings();
    if (props.focusVpn) scrollSettings("vpn");
});
</script>
