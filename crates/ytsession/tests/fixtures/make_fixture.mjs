// Regenerates node-session.json with the ORIGINAL Node encryption code.
//
//   node crates/ytsession/tests/fixtures/make_fixture.mjs
//
// The script does not re-implement anything: it lifts the `maybeEncrypt` function source
// straight out of connector/server.mjs and runs it, then writes the file exactly the way
// `persistState` does. The cookie values and the key below are fake test data.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const connectorSource = fs.readFileSync(path.resolve(here, "../../../../connector/server.mjs"), "utf8");

const start = connectorSource.indexOf("function maybeEncrypt(value) {");
const end = connectorSource.indexOf("function maybeDecrypt(record) {");
if (start === -1 || end === -1) throw new Error("maybeEncrypt was not found in connector/server.mjs");
const maybeEncryptSource = connectorSource.slice(start, end);

const encryptionKey = "fixture-installation-secret-0123456789abcdef";
const maybeEncrypt = new Function("crypto", "encryptionKey", `${maybeEncryptSource}; return maybeEncrypt;`)(
    crypto,
    encryptionKey,
);

const session = {
    label: "Local browser session",
    updatedAt: 1765324800000,
    cookieHeader: "SID=fixture-sid; SAPISID=fixture/sapisid; PREF=f6=40000000&tz=Europe.Berlin; note=grüße",
    cookieNames: ["SID", "SAPISID", "PREF", "note"],
};
const watchEvents = [
    {
        eventType: "start",
        videoId: "dQw4w9WgXcQ",
        currentTime: 0,
        duration: 212,
        watchedSeconds: 0,
        playbackRate: 1,
        paused: false,
        buffering: false,
        occurredAt: 1765324800001,
        deliveredCount: 3,
        deliveredAt: 1765324800002,
    },
];

fs.writeFileSync(
    path.join(here, "node-session.json"),
    JSON.stringify({ session: { ...session, cookieHeader: maybeEncrypt(session.cookieHeader) }, watchEvents }, null, 2),
    "utf8",
);
console.log("wrote node-session.json");
