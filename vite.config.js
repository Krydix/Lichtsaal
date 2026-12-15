import { createHash } from "node:crypto";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, URL } from "node:url";
import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

const root = fileURLToPath(new URL(".", import.meta.url));

function files(path) {
    if (!statSync(path).isDirectory()) return [path];
    return readdirSync(path)
        .sort()
        .flatMap(name => files(join(path, name)));
}

// The same sources always give the same id, so rebuilding unchanged code does
// not make every phone reload.
function remoteBuild() {
    const hash = createHash("sha256");
    for (const input of ["index.html", "package.json", "pnpm-lock.yaml", "vite.config.js", "src", "public"]) {
        for (const file of files(join(root, input))) {
            hash.update(file.slice(root.length)).update("\0").update(readFileSync(file)).update("\0");
        }
    }
    return hash.digest("hex").slice(0, 16);
}

function appVersion() {
    const cargo = readFileSync(join(root, "Cargo.toml"), "utf8");
    return /\[workspace\.package\][^[]*?^version\s*=\s*"([^"]+)"/m.exec(cargo)?.[1] ?? "";
}

// Lets an open remote notice that the app now serves a newer one.
function remoteVersion(build) {
    return {
        name: "lichtsaal-remote-version",
        apply: "build",
        generateBundle() {
            const source = JSON.stringify({ build, version: appVersion() }) + "\n";
            this.emitFile({ type: "asset", fileName: "version.json", source });
        },
    };
}

export default defineConfig(({ command }) => {
    const build = command === "build" ? remoteBuild() : "";
    return {
        plugins: [vue(), remoteVersion(build)],
        define: { "import.meta.env.LICHTSAAL_BUILD": JSON.stringify(build) },
        resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
        build: { outDir: "dist", emptyOutDir: true },
        server: {
            host: "0.0.0.0",
            port: 4174,
            strictPort: true,
            allowedHosts: [".local"],
            proxy: { "/api": { target: "http://127.0.0.1:8095", ws: true } },
        },
    };
});
