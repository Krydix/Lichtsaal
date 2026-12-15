<template>
    <div class="pairing" :class="{ standalone: !admin }">
        <form class="settings-card" @submit.prevent="submit">
            <p class="eyebrow">Lichtsaal · {{ admin ? "Settings" : "Remote" }}</p>
            <h2>{{ admin ? "Unlock settings" : "Pair this device" }}</h2>
            <p class="muted">
                {{
                    admin
                        ? "On the desktop, open Settings → Pair phone. Use the household code to approve downloads or select Show owner code to manage settings."
                        : "Scan the TV QR code for guest access, or enter a code from desktop Settings → Pair phone."
                }}
                Running without a window? Use the code in the terminal.
            </p>
            <p v-if="admin && identity.household" class="success-text">
                Household access active. You can approve downloads.
            </p>
            <label class="field"
                ><span>{{ admin ? "Household or owner" : "Pairing" }} code</span>
                <input v-model.trim="code" inputmode="numeric" autocomplete="one-time-code" maxlength="10" required />
            </label>
            <p v-if="error" role="alert" class="error-text">{{ error }}</p>
            <button class="button primary" :disabled="busy">
                {{ busy ? "Checking…" : admin ? "Unlock" : "Pair device" }}
            </button>
            <button v-if="admin" type="button" class="text-button" @click="forget()">Forget this device</button>
        </form>
    </div>
</template>
<script setup>
import { ref } from "vue";
import { pair, forget, identity } from "../stores/pairing.ts";
const props = defineProps({ admin: Boolean });
const error = ref(""),
    code = ref(""),
    busy = ref(false);
async function submit() {
    busy.value = true;
    try {
        await pair(code.value);
        if (props.admin && !identity.value.admin && !identity.value.household)
            error.value = "Enter the household or owner code.";
        code.value = "";
    } catch (e) {
        error.value = e.message;
    } finally {
        busy.value = false;
    }
}
</script>
<style scoped>
.standalone {
    display: grid;
    min-height: 100dvh;
    place-items: center;
    padding: 24px;
}
.pairing form {
    max-width: 440px;
    margin: auto;
}
input {
    letter-spacing: 0.25em;
    font-size: 20px;
}
button {
    margin: 12px 12px 0 0;
}
</style>
