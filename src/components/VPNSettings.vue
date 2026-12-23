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
            <span class="badge" :class="status.gateOpen ? 'good' : status.configured ? 'warn' : ''">{{
                statusLabel
            }}</span>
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
            <div v-if="status.mtu">
                <span>Tunnel MTU</span>
                <strong>{{ status.mtu }} bytes{{ status.reducedMtu ? " · Smaller packets for NordVPN" : "" }}</strong>
            </div>
            <div v-if="status.tunnelIp">
                <span>Address seen by others</span>
                <strong>{{ status.tunnelIp }}</strong>
            </div>
            <div v-if="status.gateOpen && status.exitCountry">
                <span>Estimated exit country</span>
                <strong>{{ status.exitCountry }}</strong>
            </div>
            <div v-if="status.directIp">
                <span>Your real address</span>
                <strong>{{ status.directIp }}</strong>
            </div>
            <div v-if="status.verifiedSecsAgo != null">
                <span>Last successful check</span>
                <strong>{{ ago(status.verifiedSecsAgo) }}</strong>
            </div>
        </div>
        <p v-if="!status.gateOpen && status.reason" class="notice" role="status">{{ status.reason }}</p>

        <template v-if="!status.configured || editing">
            <div class="segmented" role="tablist" aria-label="VPN provider">
                <button
                    type="button"
                    role="tab"
                    :aria-selected="provider === 'nordvpn'"
                    :class="{ active: provider === 'nordvpn' }"
                    @click="provider = 'nordvpn'"
                >
                    NordVPN
                </button>
                <button
                    type="button"
                    role="tab"
                    :aria-selected="provider === 'wireguard'"
                    :class="{ active: provider === 'wireguard' }"
                    @click="provider = 'wireguard'"
                >
                    Other provider
                </button>
            </div>

            <form v-if="provider === 'nordvpn'" @submit.prevent="save">
                <ol class="setup-steps">
                    <li>
                        <div>
                            <strong>Get an access token</strong>
                            <span
                                >Sign in at NordVPN, open “Set up NordVPN manually” and choose “Generate new
                                token”.</span
                            >
                        </div>
                        <a class="button secondary" :href="nordTokenUrl" target="_blank" rel="noreferrer noopener">
                            Open NordVPN ↗
                        </a>
                    </li>
                    <li>
                        <div>
                            <strong>Paste it here</strong>
                            <span>It is used once to fetch your connection key and is not stored.</span>
                        </div>
                    </li>
                </ol>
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
                <label class="field">
                    <span>Country <em>optional</em></span>
                    <input v-model.trim="country" type="text" placeholder="Fastest available" />
                    <small class="field-hint">A country name or two-letter code, for example Switzerland or CH.</small>
                </label>
                <div class="button-row">
                    <button v-if="status.configured" class="button secondary" type="button" @click="editing = false">
                        Cancel
                    </button>
                    <button class="button primary" type="submit" :disabled="busy || !token">
                        {{ busy ? "Connecting…" : "Connect" }}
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
                    <small class="field-hint"
                        >Most providers offer this file under “WireGuard” or “manual setup”.</small
                    >
                </label>
                <div class="button-row">
                    <button v-if="status.configured" class="button secondary" type="button" @click="editing = false">
                        Cancel
                    </button>
                    <button class="button primary" type="submit" :disabled="busy || !config.trim()">
                        {{ busy ? "Connecting…" : "Connect" }}
                    </button>
                </div>
            </form>
        </template>

        <div v-else class="button-row">
            <button class="button secondary danger-button" type="button" :disabled="busy" @click="remove">
                Remove VPN
            </button>
            <button class="button secondary" type="button" @click="editing = true">Change VPN</button>
            <button class="button secondary" type="button" :disabled="busy" @click="reconnect">Reconnect</button>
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
const nordTokenUrl = "https://my.nordaccount.com/dashboard/nordvpn/manual-configuration/";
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

let refreshing = false;
async function refresh() {
    if (document.hidden || refreshing) return;
    refreshing = true;
    try {
        status.value = await api.vpnStatus();
    } catch {
        // Keep the last known state until the next successful refresh.
    } finally {
        refreshing = false;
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
const remove = () => {
    if (!window.confirm("Remove the VPN? Downloads stay blocked until you set one up again.")) return;
    return run(() => api.removeVpnConfig());
};

async function dropConfig(event) {
    const file = event.dataTransfer?.files?.[0];
    if (file) config.value = await file.text();
}

onMounted(() => {
    refresh();
    document.addEventListener("visibilitychange", refresh);
    timer = window.setInterval(refresh, 5000);
});
onBeforeUnmount(() => {
    document.removeEventListener("visibilitychange", refresh);
    window.clearInterval(timer);
});
</script>
