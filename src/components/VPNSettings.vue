<template>
    <div class="settings-card vpn-settings">
        <div class="settings-title">
            <div>
                <h2>VPN safety gateway</h2>
                <p>Gluetun owns the tunnel, DNS, health monitoring, and OS firewall kill switch.</p>
            </div>
            <span class="badge" :class="status.gateOpen ? 'good' : ''">{{ statusLabel }}</span>
        </div>

        <div v-if="!status.isolationAvailable" class="notice vpn-deployment-notice">
            <strong>Isolated deployment required</strong>
            <span>
                Start the stack with <code>compose.vpn.yml</code>. The browser cannot grant firewall privileges or claim
                that the backend is inside Gluetun’s network namespace.
            </span>
        </div>

        <div v-if="status.configured" class="vpn-status-grid">
            <div>
                <span>Controller</span>
                <strong>{{ readable(status.state) }}</strong>
            </div>
            <div>
                <span>Application gate</span>
                <strong :class="status.gateOpen ? 'success-text' : ''">{{
                    status.gateOpen ? "Open" : "Closed"
                }}</strong>
            </div>
            <div>
                <span>Kill switch</span>
                <strong :class="status.killSwitchOn ? 'success-text' : ''">{{
                    status.killSwitchOn ? "Verified" : "Not verified"
                }}</strong>
            </div>
            <div v-if="testResult.publicIp">
                <span>VPN public IP</span>
                <strong>{{ testResult.publicIp }}</strong>
            </div>
        </div>
        <p v-if="status.reason" class="vpn-runtime-reason">{{ status.reason }}</p>

        <section class="vpn-profile-import" @dragover.prevent @drop.prevent="importDroppedProfile">
            <div>
                <h3>NordVPN OpenVPN profile</h3>
                <p>Drop a NordVPN <code>.ovpn</code> file to prepare a private <code>.env.vpn</code> file.</p>
            </div>
            <label class="button secondary">
                Choose profile
                <input ref="profileInput" type="file" accept=".ovpn,text/plain" hidden @change="importProfile" />
            </label>
            <p v-if="profileMessage" :class="profileError ? 'error-text' : 'success-text'">{{ profileMessage }}</p>
            <template v-if="generatedEnv">
                <label class="field">
                    <span>Generated .env.vpn</span>
                    <textarea class="vpn-env-output" :value="generatedEnv" readonly rows="14" spellcheck="false" />
                </label>
                <div class="button-row">
                    <button class="button primary" type="button" @click="copyGeneratedEnv">
                        Copy environment file
                    </button>
                </div>
            </template>
        </section>

        <form class="vpn-form" @submit.prevent="save">
            <p v-if="status.required" class="vpn-required">
                VPN acquisition protection is required by this deployment.
            </p>
            <label v-else class="indexer-enabled vpn-enabled">
                <input
                    v-model="form.enabled"
                    type="checkbox"
                    :disabled="!status.isolationAvailable && !status.enabled"
                />
                <span>Connect Gluetun and require its gate for acquisition</span>
            </label>
            <div class="field-row">
                <label class="field">
                    <span>Control server URL</span>
                    <input v-model.trim="form.controlUrl" type="url" required />
                </label>
                <label class="field">
                    <span>Health server URL</span>
                    <input v-model.trim="form.healthUrl" type="url" required />
                </label>
            </div>
            <div class="field-row">
                <label class="field">
                    <span>Control authentication</span>
                    <select v-model="form.authMode">
                        <option value="api_key">API key</option>
                        <option value="basic">Basic authentication</option>
                        <option value="none">None (loopback only)</option>
                    </select>
                </label>
                <label v-if="form.authMode === 'basic'" class="field">
                    <span>Username</span>
                    <input v-model.trim="form.username" autocomplete="username" required />
                </label>
            </div>
            <label v-if="form.authMode !== 'none'" class="field">
                <span>{{ form.authMode === "api_key" ? "Control API key" : "Password" }}</span>
                <input
                    v-model.trim="form.credential"
                    type="password"
                    autocomplete="new-password"
                    :placeholder="credentialCanBeKept ? 'Saved — leave blank to keep' : ''"
                />
            </label>
            <div class="button-row">
                <button v-if="status.configured" class="button secondary" type="button" :disabled="busy" @click="test">
                    Test gateway
                </button>
                <button
                    v-if="status.configured && !status.required"
                    class="button secondary danger-button"
                    type="button"
                    :disabled="busy"
                    @click="remove"
                >
                    Remove
                </button>
                <button class="button primary" :disabled="!canSave">
                    {{ busy ? "Saving…" : form.enabled ? "Save and connect" : "Save configuration" }}
                </button>
            </div>
        </form>
        <p v-if="message" :class="messageError ? 'error-text' : 'success-text'">{{ message }}</p>
        <p class="settings-footnote">
            The control credential is encrypted by the local Go backend and never returned to this browser. VPN provider
            credentials, <code>NET_ADMIN</code>, <code>/dev/net/tun</code>, LAN exceptions, and the firewall namespace
            remain deployment settings so a compromised browser cannot weaken the kill switch.
        </p>
    </div>
</template>

<script setup>
import { computed, onBeforeUnmount, onMounted, reactive, ref } from "vue";
import { api } from "../api.js";

const status = ref({
    configured: false,
    enabled: false,
    provider: "gluetun",
    isolationAvailable: false,
    required: false,
    state: "stopped",
    gateOpen: false,
    killSwitchOn: false,
    hasCredential: false,
});
const testResult = ref({});
const busy = ref(false);
const message = ref("");
const messageError = ref(false);
const profileInput = ref(null);
const profileMessage = ref("");
const profileError = ref(false);
const generatedEnv = ref("");
const form = reactive({
    enabled: false,
    controlUrl: "http://127.0.0.1:8000",
    healthUrl: "http://127.0.0.1:9999",
    authMode: "api_key",
    username: "",
    credential: "",
});
let refreshTimer;

const statusLabel = computed(() => {
    if (status.value.gateOpen) return "Protected";
    if (!status.value.configured) return "Setup required";
    if (!status.value.enabled) return "Disabled";
    return readable(status.value.state);
});

const credentialCanBeKept = computed(() => status.value.hasCredential && form.authMode === status.value.authMode);

const canSave = computed(() => {
    if (busy.value || !form.controlUrl || !form.healthUrl) return false;
    if ((form.enabled || status.value.required) && !status.value.isolationAvailable) return false;
    if (form.authMode === "basic" && !form.username) return false;
    if (form.authMode !== "none" && !form.credential && !credentialCanBeKept.value) return false;
    return true;
});

async function load(updateForm = true) {
    try {
        const payload = await api.vpnSettings();
        status.value = payload;
        if (updateForm) {
            Object.assign(form, {
                enabled: payload.enabled ?? false,
                controlUrl: payload.controlUrl || "http://127.0.0.1:8000",
                healthUrl: payload.healthUrl || "http://127.0.0.1:9999",
                authMode: payload.authMode || "api_key",
                username: payload.username || "",
                credential: "",
            });
        }
    } catch (error) {
        show(`Couldn’t load VPN settings. ${error.message}`, true);
    }
}

async function save() {
    if (!canSave.value) return;
    busy.value = true;
    message.value = "";
    try {
        status.value = await api.saveVpnSettings({
            ...form,
            enabled: status.value.required || form.enabled,
            clearCredential: false,
        });
        form.credential = "";
        show(form.enabled ? "VPN configuration saved. Waiting for Gluetun health." : "VPN configuration saved.");
        globalThis.setTimeout(() => void load(false), 800);
    } catch (error) {
        show(`Couldn’t save VPN settings. ${error.message}`, true);
    } finally {
        busy.value = false;
    }
}

async function test() {
    busy.value = true;
    message.value = "";
    try {
        testResult.value = await api.testVpnSettings();
        const detail = testResult.value.publicIp ? ` Public IP: ${testResult.value.publicIp}.` : "";
        show(
            testResult.value.healthy
                ? `Gluetun is reachable and healthy.${detail}`
                : `Gluetun is reachable but reports ${testResult.value.vpnStatus || "unhealthy"}.`,
            !testResult.value.healthy,
        );
        await load(false);
    } catch (error) {
        show(`VPN test failed. ${error.message}`, true);
    } finally {
        busy.value = false;
    }
}

async function remove() {
    if (!window.confirm("Remove the saved Gluetun control configuration and close the application VPN gate?")) return;
    busy.value = true;
    try {
        status.value = await api.removeVpnSettings();
        testResult.value = {};
        Object.assign(form, {
            enabled: status.value.required,
            controlUrl: "http://127.0.0.1:8000",
            healthUrl: "http://127.0.0.1:9999",
            authMode: "api_key",
            username: "",
            credential: "",
        });
        show("VPN configuration removed. Acquisition remains fail-closed.");
    } catch (error) {
        show(`Couldn’t remove VPN settings. ${error.message}`, true);
    } finally {
        busy.value = false;
    }
}

function readable(value) {
    const text = String(value || "stopped").replaceAll("_", " ");
    return text.charAt(0).toUpperCase() + text.slice(1);
}

function show(value, error = false) {
    message.value = value;
    messageError.value = error;
}

async function importDroppedProfile(event) {
    await readProfile(event.dataTransfer?.files?.[0]);
}

async function importProfile(event) {
    await readProfile(event.target.files?.[0]);
    event.target.value = "";
}

async function readProfile(file) {
    profileMessage.value = "";
    generatedEnv.value = "";
    if (!file) return;
    if (!file.name.toLowerCase().endsWith(".ovpn")) {
        setProfileMessage("Choose a NordVPN OpenVPN .ovpn profile.", true);
        return;
    }

    try {
        const profile = await file.text();
        const parsed = parseNordVpnProfile(profile);
        generatedEnv.value = buildVpnEnvironment(parsed);
        setProfileMessage(`Read ${file.name}: ${parsed.protocol.toUpperCase()} via ${parsed.hostname}.`);
    } catch (error) {
        setProfileMessage(error.message, true);
    }
}

function parseNordVpnProfile(profile) {
    const lines = profile.split(/\r?\n/);
    const remote = lines
        .map(line => line.trim().split(/\s+/))
        .find(parts => parts[0]?.toLowerCase() === "remote" && parts[1]);
    const protocol = lines
        .map(line => line.trim().split(/\s+/))
        .find(parts => parts[0]?.toLowerCase() === "proto" && parts[1])?.[1]
        ?.toLowerCase();
    const remoteHostname = remote?.[1]?.toLowerCase();
    const certificateHostname = lines
        .map(line =>
            line
                .trim()
                .match(/^verify-x509-name\s+CN=([^\s]+)/i)?.[1]
                ?.toLowerCase(),
        )
        .find(Boolean);
    const hostname = remoteHostname?.endsWith(".nordvpn.com") ? remoteHostname : certificateHostname;

    if (!hostname || !hostname.endsWith(".nordvpn.com")) {
        throw new Error("This does not appear to be a NordVPN OpenVPN profile with a NordVPN server certificate name.");
    }
    if (!protocol?.includes("udp") && !protocol?.includes("tcp")) {
        throw new Error("The OpenVPN profile does not specify a supported UDP or TCP protocol.");
    }

    return { hostname, protocol: protocol.includes("tcp") ? "tcp" : "udp" };
}

function buildVpnEnvironment({ hostname, protocol }) {
    return [
        "# Generated locally from a NordVPN OpenVPN profile. Keep this file private.",
        "VPN_SERVICE_PROVIDER=nordvpn",
        "VPN_TYPE=openvpn",
        `OPENVPN_PROTOCOL=${protocol}`,
        `SERVER_HOSTNAMES=${hostname}`,
        "OPENVPN_USER=PASTE_NORDVPN_SERVICE_USERNAME",
        "OPENVPN_PASSWORD=PASTE_NORDVPN_SERVICE_PASSWORD",
        `GLUETUN_CONTROL_API_KEY=${generateControlApiKey()}`,
        "FIREWALL_OUTBOUND_SUBNETS=",
        `TZ=${Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC"}`,
    ].join("\n");
}

function generateControlApiKey() {
    const values = new Uint8Array(32);
    globalThis.crypto.getRandomValues(values);
    return Array.from(values, value => value.toString(16).padStart(2, "0")).join("");
}

async function copyGeneratedEnv() {
    try {
        await navigator.clipboard.writeText(generatedEnv.value);
        setProfileMessage(
            "Environment file copied. Replace the two NordVPN service credential placeholders before use.",
        );
    } catch {
        setProfileMessage("Couldn’t copy automatically. Select the generated text and copy it manually.", true);
    }
}

function setProfileMessage(value, error = false) {
    profileMessage.value = value;
    profileError.value = error;
}

onMounted(() => {
    void load();
    refreshTimer = globalThis.setInterval(() => {
        if (status.value.configured && status.value.enabled && !busy.value) void load(false);
    }, 3000);
});

onBeforeUnmount(() => globalThis.clearInterval(refreshTimer));
</script>
