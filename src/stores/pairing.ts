import { ref } from "vue";
import { request } from "../http.ts";
type Identity = { paired: boolean; admin: boolean; household?: boolean; nativeSettings?: boolean };
export const identity = ref<Identity>({ paired: false, admin: false });
export async function checkPairing() {
    const code = location.hash.match(/^#pair=(\d{8})$/)?.[1];
    if (code) history.replaceState(null, "", location.pathname + location.search);
    identity.value = await request<Identity>("/api/pair");
    if (code && !identity.value.paired) await pair(code);
}
export async function pair(code: string) {
    identity.value = await request<Identity>("/api/pair", { method: "POST", body: JSON.stringify({ code }) });
}
export async function forget(others = false) {
    await request("/api/pair" + (others ? "?others=1" : ""), { method: "DELETE" });
    if (!others) identity.value = { paired: false, admin: false };
}
