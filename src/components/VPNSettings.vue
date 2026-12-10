<template>
    <div class="settings-card vpn-settings">
        <div class="settings-title">
            <div>
                <h2>Download protection</h2>
                <p>
                    Downloads and release searches run only inside a built-in VPN tunnel. The rest of this computer
                    keeps its normal connection.
                </p>
            </div>
            <span class="badge" :class="status.gateOpen ? 'good' : ''">{{ statusLabel }}</span>
        </div>

        <div v-if="status.configured" class="vpn-status-grid">
            <div>
                <span>Downloads</span>
                <strong :class="status.gateOpen ? 'success-text' : 'error-text'">{{
                    status.gateOpen ? "Allowed" : "Blocked"
                }}</strong>
            </div>
            <div v-if="status.server">
                <span>VPN server</span>
                <strong>{{ status.server }}</strong>
            </div>
            <div v-if="status.tunnelIp">
                <span>Address seen by others</span>
                <strong>{{ status.tunnelIp }}</strong>
            </div>
            <div v-if="status.directIp">
                <span>Your real address</span>
                <strong>{{ status.directIp }}</strong>
            </div>
            <div v-if="status.gateOpen && status.verifiedSecsAgo != null">
                <span>Last checked</span>
                <strong>{{ ago(status.verifiedSecsAgo) }}</strong>
            </div>
        </div>
        <p v-if="!status.gateOpen && status.reason" class="vpn-runtime-reason">{{ status.reason }}</p>

        <template v-if="!status.configured || editing">
            <div class="button-row">
                <button
                    class="button"
                    :class="provider === 'nordvpn' ? 'primary' : 'secondary'"
                    type="button"
                    @click="provider = 'nordvpn'"
                >
                    NordVPN
                </button>
                <button
                    class="button"
                    :class="provider === 'wireguard' ? 'primary' : 'secondary'"
                    type="button"
                    @click="provider = 'wireguard'"
                >
                    Other provider (WireGuard file)
                </button>
            </div>

            <form v-if="provider === 'nordvpn'" @submit.prevent="save">
                <label class="field">
                    <span>NordVPN access token</span>
                    <input
                        v-model.trim="token"
                        type="password"
                        autocomplete="off"
                        spellcheck="false"
                        placeholder="Paste the token"
                    />
                </label>
                <p class="vpn-runtime-reason">
                    Create it in your Nord Account under NordVPN, Manual setup, Generate new token. It is used once to
                    fetch your connection key and is not stored.
                </p>
                <label class="field">
                    <span>Country (optional)</span>
                    <input v-model.trim="country" type="text" placeholder="Fastest available" />
                </label>
                <div class="button-row">
                    <button class="button primary" type="submit" :disabled="busy || !token">
                        {{ busy ? "Connecting…" : "Connect" }}
                    </button>
                    <button v-if="status.configured" class="button secondary" type="button" @click="editing = false">
                        Cancel
                    </button>
                </div>
            </form>

            <form v-else @submit.prevent="save" @dragover.prevent @drop.prevent="dropConfig">
                <label class="field">
                    <span>WireGuard configuration</span>
                    <textarea
                        v-model="config"
                        class="vpn-env-output"
                        rows="10"
                        spellcheck="false"
                        placeholder="Paste or drop the .conf file from your VPN provider"
                    />
                </label>
                <div class="button-row">
                    <button class="button primary" type="submit" :disabled="busy || !config.trim()">
                        {{ busy ? "Connecting…" : "Connect" }}
                    </button>
                    <button v-if="status.configured" class="button secondary" type="button" @click="editing = false">
                        Cancel
                    </button>
                </div>
            </form>
        </template>

        <div v-else class="button-row">
            <button class="button secondary" type="button" :disabled="busy" @click="reconnect">Reconnect</button>
            <button class="button secondary" type="button" @click="editing = true">Change VPN</button>
            <button class="button secondary" type="button" :disabled="busy" @click="remove">Remove VPN</button>
        </div>

        <p v-if="error" class="error-text">{{ error }}</p>
    </div>
</template>

<script setup>
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { api } from "../api.js";

const status = ref({ configured: false, gateOpen: false, phase: "not_configured", reason: "" });
const provider = ref("nordvpn");
const token = ref("");
const country = ref("");
const config = ref("");
const editing = ref(false);
const busy = ref(false);
const error = ref("");
let timer = 0;

const labels = {
    not_configured: "Not set up",
    connecting: "Connecting",
    verifying: "Checking",
    protected: "Protected",
    reconnecting: "Reconnecting",
    error: "Blocked",
};
const statusLabel = computed(() => (status.value.gateOpen ? "Protected" : (labels[status.value.phase] ?? "Blocked")));

function ago(seconds) {
    if (seconds < 60) return "just now";
    const minutes = Math.round(seconds / 60);
    return `${minutes} min ago`;
}

async function refresh() {
    try {
        status.value = await api.vpnStatus();
    } catch {
        // The next poll retries; the last known state stays visible.
    }
}

async function run(action) {
    busy.value = true;
    error.value = "";
    try {
        status.value = await action();
        return true;
    } catch (failure) {
        error.value = failure.message;
        return false;
    } finally {
        busy.value = false;
    }
}

async function save() {
    const payload =
        provider.value === "nordvpn"
            ? { provider: "nordvpn", token: token.value, country: country.value || null }
            : { provider: "wireguard", config: config.value };
    if (await run(() => api.saveVpnConfig(payload))) {
        token.value = "";
        config.value = "";
        editing.value = false;
    }
}

const reconnect = () => run(() => api.reconnectVpn());
const remove = () => run(() => api.removeVpnConfig());

async function dropConfig(event) {
    const file = event.dataTransfer?.files?.[0];
    if (file) config.value = await file.text();
}

onMounted(() => {
    refresh();
    timer = window.setInterval(refresh, 3000);
});
onBeforeUnmount(() => window.clearInterval(timer));
</script>
