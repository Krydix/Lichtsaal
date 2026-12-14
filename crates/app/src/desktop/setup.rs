use super::*;
use std::io::Read;

pub(super) struct Guide {
    pub name: &'static str,
    pub site: &'static str,
    pub instructions: &'static str,
}

pub(super) const GUIDES: &[Guide] = &[
    Guide {
        name: "NordVPN",
        site: "https://my.nordaccount.com/dashboard/nordvpn/manual-configuration/",
        instructions: "Generate an access token under Manual setup. Enter it once to get a NordLynx key. Leave country blank for recommended P2P servers.",
    },
    Guide {
        name: "Proton VPN",
        site: "https://account.protonvpn.com/downloads",
        instructions: "Under WireGuard configuration, name the connection and choose a P2P server. Create and download the configuration.",
    },
    Guide {
        name: "Mullvad",
        site: "https://mullvad.net/en/account/wireguard-config",
        instructions: "Generate a WireGuard key for this Mac and choose server locations. Download and unzip your configurations before importing.",
    },
    Guide {
        name: "Surfshark",
        site: "https://my.surfshark.com/vpn/manual-setup/main/wireguard",
        instructions: "Open Manual setup, choose WireGuard and create a key pair. Download a configuration for each location. Include the private key in each file.",
    },
    Guide {
        name: "IVPN",
        site: "https://www.ivpn.net/account/",
        instructions: "Use the WireGuard configuration generator with a dedicated key. Select a server and download the full client configuration.",
    },
    Guide {
        name: "AirVPN",
        site: "https://airvpn.org/generator/",
        instructions: "In Config Generator choose WireGuard, a device and one or more servers. Extract the .conf files before importing.",
    },
    Guide {
        name: "Other WireGuard",
        site: "",
        instructions: "Export a standard WireGuard client profile with one peer, IPv4 address, IPv4 DNS and a default IPv4 route. OpenVPN and shell hooks are unsupported.",
    },
];

pub(super) fn profiles(files: Vec<PathBuf>) -> anyhow::Result<Value> {
    anyhow::ensure!(
        (1..=8).contains(&files.len()),
        "Select one to eight WireGuard .conf files."
    );
    let mut profiles = vec![];
    for file in files {
        anyhow::ensure!(
            file.extension().is_some_and(|s| s.eq_ignore_ascii_case("conf")) && file.is_file(),
            "Choose extracted WireGuard .conf files."
        );
        let mut text = String::new();
        std::fs::File::open(file)?.take(65537).read_to_string(&mut text)?;
        anyhow::ensure!(text.len() <= 65536, "Each WireGuard file must be at most 64 KB.");
        profiles.push(text);
    }
    Ok(json!({"provider":"wireguard","config":profiles.remove(0),"backups":profiles}))
}

impl Desktop {
    pub(super) fn import_vpn(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import WireGuard".into()),
        });
        let runtime = self.services.runtime.clone();
        let generation = self.generation;
        cx.spawn(async move |view, cx| {
            let result = match paths.await {
                Ok(Ok(Some(files))) => runtime
                    .spawn_blocking(move || profiles(files))
                    .await
                    .unwrap_or_else(|e| Err(e.into())),
                Ok(Ok(None)) => return,
                _ => Err(anyhow::anyhow!("Could not open the file picker.")),
            };
            let _ = view.update(cx, |v, cx| {
                if v.generation != generation {
                    return;
                }
                match result {
                    Ok(body) => v.send("PUT", "/api/vpn/config".into(), body, After::Refresh, cx),
                    Err(e) => v.message = e.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn remember_mode(&self, desktop: bool) {
        if let Err(e) = self.services.api.preference("desktop", json!(desktop)) {
            eprintln!("Could not remember window mode: {e}");
        }
    }
    pub(super) fn backup(&mut self, restore: bool, cx: &mut Context<Self>) {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let save = (!restore).then(|| cx.prompt_for_new_path(&home, Some("Lichtsaal-progress.json")));
        let open = restore.then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Merge progress".into()),
            })
        });
        let runtime = self.services.runtime.clone();
        let api = self.services.api.clone();
        cx.spawn(async move |view, cx| {
            let path = if let Some(save) = save {
                save.await.ok().and_then(Result::ok).flatten()
            } else {
                open.unwrap()
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
                    .and_then(|files| files.into_iter().next())
            };
            let Some(path) = path else { return };
            let result = runtime
                .spawn(async move { api.progress_backup(path, restore).await })
                .await;
            let _ = view.update(cx, |v, cx| {
                v.message = match result {
                    Ok(Ok(n)) if restore => format!("Merged {n} progress entries."),
                    Ok(Ok(n)) => format!("Backed up {n} progress entries."),
                    Ok(Err(e)) => e.to_string(),
                    Err(e) => e.to_string(),
                };
                cx.notify();
            });
        })
        .detach();
    }
}
