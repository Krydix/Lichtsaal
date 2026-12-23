use super::*;

fn edit(kind: &'static str, data: &Value) -> Action {
    Action::Form(Form::new(kind, data))
}
fn test(path: impl Into<String>) -> Action {
    Action::Send("POST", path.into(), Value::Null, After::Test)
}
fn pick(item: &Value) -> Option<(FolderKind, PathBuf)> {
    let kind = match item["kind"].as_str()? {
        "movies" => FolderKind::Movies,
        "tvshows" => FolderKind::TvShows,
        _ => return None,
    };
    Some((kind, PathBuf::from(item["path"].as_str()?)))
}
fn group(name: &str) -> Div {
    column()
        .gap_3()
        .py_4()
        .border_t(unit(1.))
        .border_color(rgba(LINE))
        .child(title(name))
}
impl Ui<'_, '_> {
    fn choice(&self, name: impl Into<String>, active: bool, action: Action) -> Stateful<Div> {
        if active {
            self.styled_button(name, action, TEXT, 0xffffff).text_color(self.rgb(INK))
        } else {
            self.button(name, action)
        }
    }
    /// Looks like a button but does nothing, and arrows skip it.
    fn unavailable(&self, name: &str) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .text_size(unit(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .h(unit(38.))
            .px_4()
            .rounded(unit(12.))
            .border(unit(2.))
            .border_color(self.rgba(LINE))
            .bg(self.rgb(SURFACE))
            .text_color(self.rgb(DIM))
            .opacity(0.5)
            .child(name.to_owned())
    }
    pub(super) fn form(&self, form: &Form) -> Div {
        let mut body = column()
            .p_4()
            .bg(self.rgb(PANEL))
            .rounded_lg()
            .child(title(match form.kind {
                "wireguard" => "WireGuard",
                "nordvpn" => "NordVPN",
                "indexer" => "Release source",
                "kodi" => "Kodi",
                _ => "TMDB",
            }));
        for (i, (name, value, secret)) in form.fields.iter().enumerate() {
            let active = self.d.editing && i == form.active;
            let s = if *secret {
                "•".repeat(value.chars().count().min(24))
            } else {
                value.clone()
            };
            let s = if active && !self.d.selected {
                let pos = if *secret { s.len() } else { self.d.cursor };
                format!("{}│{}", &s[..pos], &s[pos..])
            } else {
                s
            };
            body = body.child(self.label(*name)).child(
                self.field(
                    Action::Field(i),
                    s,
                    (active && !self.d.selected).then_some(self.d.cursor),
                    *secret,
                )
                .flex()
                .items_center()
                .bg(self.rgb(FIELD))
                .border(unit(1.))
                .border_color(self.rgba(if active { 0xff6074ff } else { LINE }))
                .rounded_md()
                .h(unit(36.))
                .px_3(),
            );
        }
        body.child(
            row()
                .flex_wrap()
                .when(form.kind == "indexer", |r| {
                    r.child(self.choice("Enabled", form.enabled, Action::Toggle))
                })
                .when(form.kind == "kodi", |r| {
                    r.child(self.button("Test connection", Action::Save(true)))
                })
                .child(spacer())
                .child(self.button("Cancel", Action::Close))
                .child(self.primary("Save", Action::Save(false))),
        )
    }
    /// Libraries found in Plex, Kodi, Jellyfin and common folders, offered
    /// so a first launch needs no folder picker.
    fn suggestions(&self) -> Option<Div> {
        if self.page.looking && self.page.found.is_null() {
            return Some(group("Found on this computer").child(self.label("Looking for movies and shows…")));
        }
        let items = list(&self.page.found["items"]);
        if items.is_empty() {
            return None;
        }
        let picks: Vec<(FolderKind, PathBuf)> = items.iter().filter_map(pick).collect();
        let mut section = group("Found on this computer")
            .child(self.label(
                "These folders hold movies or shows, some already used by other media apps. Lichtsaal only reads them.",
            ))
            .when(picks.len() > 1, |s| {
                s.child(row().child(self.primary(
                    format!("Add all {}", picks.len()),
                    Action::EditFolder(FolderEdit::AddMany(picks.clone())),
                )))
            });
        for item in items {
            let Some((kind, path)) = pick(item) else { continue };
            let names: Vec<_> = list(&item["names"]).iter().filter_map(Value::as_str).collect();
            let origins: Vec<_> = list(&item["origins"])
                .iter()
                .filter_map(Value::as_str)
                .filter(|o| *o != "Common folder")
                .collect();
            let count = item["entries"].as_u64().unwrap_or_default();
            let mut from = if origins.is_empty() {
                "Common folder".to_owned()
            } else {
                format!("In {}", origins.join(", "))
            };
            if !names.is_empty() {
                from = format!("{from} as “{}”", names.join("”, “"));
            }
            let kind_name = if kind == FolderKind::Movies { "Movies" } else { "TV Shows" };
            section = section.child(
                row()
                    .child(
                        column()
                            .min_w_0()
                            .flex_1()
                            .child(div().truncate().child(format!("{kind_name} · {}", path.display())))
                            .child(
                                self.label(format!("{from} · {count} {}", if count == 1 { "item" } else { "items" }))
                                    .truncate(),
                            ),
                    )
                    .child(self.button("Add", Action::EditFolder(FolderEdit::Add(kind, path)))),
            );
        }
        Some(section)
    }

    fn folders(&self, data: &Value) -> Div {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let minutes = now.saturating_sub(data["scanned"].as_u64().unwrap_or(now)) / 60;
        let last = if minutes == 0 {
            "Scanned just now".to_owned()
        } else {
            format!("Scanned {minutes} min ago")
        };
        let mut section = group("Library").child(
            row()
                .flex_wrap()
                .child(self.label(last).flex_1())
                .child(self.button("Scan library", post("/api/kodi/scan", Value::Null))),
        );
        section = section.child(self.label(
            "Lichtsaal only reads these folders. Paired devices can browse their titles.",
        ));
        for (kind, name, key) in [
            (FolderKind::Movies, "Movies", "movies"),
            (FolderKind::TvShows, "TV Shows", "tvshows"),
        ] {
            section = section.child(
                row()
                    .child(div().child(name))
                    .child(spacer())
                    .child(self.button("Add folder…", Action::ChooseFolder(Some(kind)))),
            );
            for (index, source) in list(&data["sources"])
                .iter()
                .enumerate()
                .filter(|(_, item)| item["kind"] == key)
            {
                let path = text(source, "path");
                let count = source["count"].as_u64().unwrap_or_default();
                section = section.child(
                    row()
                        .child(self.label(format!("{}  ·  {path}", index + 1)).min_w_0().flex_1().truncate())
                        .child(self.label(if source["online"] == true {
                            format!("{count} {}", if count == 1 { "title" } else { "titles" })
                        } else {
                            "Offline".into()
                        }))
                        .child(self.button(
                            "Remove",
                            confirm(
                                "Remove this source? Files and watch history will be kept.",
                                Action::EditFolder(FolderEdit::Remove(path.into())),
                            ),
                        )),
                );
            }
        }
        let mut storage = row().child(div().child("Managed storage")).child(spacer());
        if data["managedOnline"] == false {
            storage = storage.child(self.label("Offline"));
        }
        if data["overridden"] == true {
            storage = storage.child(self.label("Set by environment"));
        } else if data["pending"].is_string() {
            storage = storage.child(self.button("Cancel change", Action::EditFolder(FolderEdit::CancelStorage)));
        } else {
            storage = storage.child(self.button("Change…", Action::ChooseFolder(None)));
        }
        section = section
            .child(storage)
            .child(self.label(text(data, "managed")).truncate())
            .child(self.label(
                "Downloads and imports share this location. Choose an empty folder to change it.",
            ));
        if let Some(next) = data["pending"].as_str().filter(|_| data["overridden"] != true) {
            section = section.child(self.label(format!(
                "After restart, when storage is online and downloads are idle · {next}"
            )));
        }
        section
    }

    pub(super) fn settings(&self) -> Div {
        let data = &self.page.data;
        let mut player = group("Player").child(
            row()
                .flex_wrap()
                .child(self.choice(
                    if cfg!(target_os = "macos") { "This Mac" } else { "This computer" },
                    data["player"] == "builtin",
                    put("/api/player", json!({"player":"builtin"})),
                ))
                .child(if data["kodiConfigured"] == false && data["player"] != "kodi" {
                    // Kodi can only be chosen once it is configured.
                    self.unavailable("Kodi").into_any_element()
                } else {
                    self.choice("Kodi", data["player"] == "kodi", put("/api/player", json!({"player":"kodi"})))
                        .into_any_element()
                })
                .child(self.button("Configure Kodi", edit("kodi", &data["kodi"])))
                .child(self.button("Discover", Action::Open(Page::Devices))),
        );
        let mut quality = row().flex_wrap().child(self.label("YouTube quality"));
        quality = quality.child(self.choice(
            "Auto",
            data["options"]["maxHeight"] == 0,
            put("/api/settings/quality", json!({"maxHeight":0})),
        ));
        for max in [720, 1080, 1440, 2160] {
            quality = quality.child(self.choice(
                format!("{max}p"),
                data["options"]["maxHeight"] == max,
                put("/api/settings/quality", json!({"maxHeight":max})),
            ));
        }
        player = player.child(quality);
        let prefs = &data["languages"]["preferences"];
        for (key, name, values) in [
            (
                "audio",
                "Audio language",
                &["original", "en", "de", "fr", "es", "it", "ja"][..],
            ),
            ("subtitles", "Subtitles", &["off", "automatic", "always"][..]),
            (
                "subtitleLanguage",
                "Subtitle language",
                &["en", "de", "fr", "es", "it", "ja"][..],
            ),
        ] {
            let mut options = row().flex_wrap().child(self.label(name));
            let select = |s: &str| {
                let mut next = prefs.clone();
                next[key] = json!(s);
                self.choice(s.to_uppercase(), prefs[key] == s, put("/api/settings/languages", next))
            };
            for &value in values {
                options = options.child(select(value));
            }
            if key != "subtitles" {
                let current = text(prefs, key);
                if !values.contains(&current) {
                    options = options.child(select(current));
                }
                if self.d.languages == Some(key) {
                    options = options.child(self.button("Less", Action::Languages(None)));
                    for value in list(&data["languages"]["codes"])
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|v| !values.contains(v) && *v != current)
                    {
                        options = options.child(select(value));
                    }
                } else {
                    options = options.child(self.button("More…", Action::Languages(Some(key))));
                }
            }
            player = player.child(options);
        }
        let mut account = group("YouTube");
        if data["account"]["connected"] == true {
            account = account.child(
                row()
                    .flex_wrap()
                    .child(self.label(format!("Connected   {}", text(&data["account"], "label"))))
                    .child(self.button(
                        "Disconnect",
                        confirm("Remove the YouTube session?", remove("/api/account/session")),
                    )),
            );
        } else {
            let mut actions = row().flex_wrap();
            if data["browser"]["ready"] == true {
                actions = actions
                    .child(self.primary("Finish connecting", post("/api/account/browser/complete", Value::Null)))
                    .child(self.button("Close sign-in window", remove("/api/account/browser")));
            } else {
                actions =
                    actions.child(self.button("Sign in with Chrome", post("/api/account/browser/start", Value::Null)));
                for browser in list(&data["imports"]["browsers"]) {
                    actions = actions.child(self.button(
                        format!("Use {} sign-in", text(browser, "name")),
                        confirm(
                            "Use this browser’s YouTube session on this computer?",
                            post("/api/account/import", json!({"browser":browser["id"]})),
                        ),
                    ));
                }
            }
            account = account.child(actions);
        }
        let tmdb = "/api/media/v1/settings/tmdb";
        let catalog = group("Library artwork and metadata").child(
            row()
                .flex_wrap()
                .child(self.button("Set TMDB token", edit("tmdb", &Value::Null)))
                .when(data["tmdb"]["configured"] == true, |r| {
                    r.child(self.button("Test", test(format!("{tmdb}/test"))))
                        .child(self.button("Remove token", confirm("Remove the saved TMDB token?", remove(tmdb))))
                }),
        );
        let vpn = &data["vpn"];
        let mut network = group("Download VPN")
            .child(self.label("Only downloads and release searches use this tunnel. Playback and YouTube use your regular connection."))
            .child(self.label(if vpn["gateOpen"] == true {
                let country = vpn["exitCountry"].as_str().map(|code| format!(" · Exit country {code}")).unwrap_or_default();
                format!("Verified · {} · {}{country}", text(vpn, "server"), text(vpn, "tunnelIp"))
            } else {
                format!("Downloads paused · {}", text(vpn, "reason"))
            }));
        if let Some(mtu) = vpn["mtu"].as_u64() {
            let detail = if vpn["reducedMtu"] == true { " · Smaller packets for NordVPN" } else { "" };
            network = network.child(self.label(format!("Tunnel MTU · {mtu} bytes{detail}")));
        }
        if let Some(seconds) = vpn["verifiedSecsAgo"].as_u64() {
            let age = match seconds {
                0..=59 => format!("{seconds}s"),
                60..=3599 => format!("{}m {}s", seconds / 60, seconds % 60),
                _ => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
            };
            network = network.child(self.label(format!("Last successful check · {age} ago")));
        }
        if vpn["configured"] == true {
            network = network.child(
                row()
                    .flex_wrap()
                    .child(self.button("Reconnect and verify", post("/api/vpn/reconnect", Value::Null)))
                    .child(self.button(
                        "Remove VPN",
                        confirm("Remove the VPN and block downloads?", remove("/api/vpn/config")),
                    )),
            );
        }
        let mut choices = row().flex_wrap();
        for (index, guide) in setup::GUIDES.iter().enumerate() {
            choices = choices.child(self.choice(guide.name, self.d.guide == Some(index), Action::Guide(index)));
        }
        network = network.child(choices);
        if let Some(guide) = self.d.guide.map(|i| &setup::GUIDES[i]) {
            let mut actions = row().flex_wrap();
            if !guide.site.is_empty() {
                actions = actions.child(self.button(format!("Open {} ↗", guide.name), Action::Visit(guide.site)));
            }
            if guide.name == "NordVPN" {
                actions = actions.child(self.primary("Enter token", edit("nordvpn", &Value::Null)));
            }
            network = network.child(self.label(guide.instructions))
                .child(self.label("Select up to eight .conf files for automatic fallback. Saving replaces the current VPN and starts verification."))
                .child(self.label(if cfg!(target_os = "macos") {
                    "Keys are saved in Keychain."
                } else if cfg!(windows) {
                    "Windows encrypts the keys for your user account."
                } else {
                    "Keys are stored in a private file in your user account."
                }))
                .child(self.label("Verification compares your normal IP and tunnel IP using ipify, icanhazip or ifconfig.me. Downloads stay blocked until they differ."))
                .child(actions.child(self.button("Import .conf…",Action::ImportVpn)).child(self.button("Paste profile",edit("wireguard",&Value::Null))));
        }
        let mut sources = group("Release sources");
        let manual = data["downloads"]["releasePicker"] == "manual";
        sources = sources
            .child(
                row()
                    .flex_wrap()
                    .child(self.label("Who picks the release"))
                    .child(self.choice(
                        "Automatic",
                        !manual,
                        put("/api/media/v1/settings/downloads", json!({"releasePicker":"auto"})),
                    ))
                    .child(self.choice(
                        "I choose",
                        manual,
                        put("/api/media/v1/settings/downloads", json!({"releasePicker":"manual"})),
                    )),
            )
            .child(self.label(if manual {
                "You choose from the list of releases for every request."
            } else {
                "Lichtsaal downloads the release with the best balance of quality and seeders."
            }));
        for item in list(&data["sources"]["items"]) {
            let id = encode(text(item, "id"));
            let root = "/api/media/v1/settings/indexers";
            let url = format!("{root}/{id}");
            let enabled = item["enabled"] == true;
            let mut controls = row()
                .flex_wrap()
                .child(div().flex_1().min_w(unit(95.)).child(text(item, "name").to_owned()))
                .child(self.button("Test", test(format!("{url}/test"))));
            if item["type"] == "builtin" {
                controls = controls.child(self.choice(
                    if enabled { "On" } else { "Off" },
                    enabled,
                    put(&format!("{root}/builtin/{id}"), json!({"enabled":!enabled})),
                ));
            } else {
                controls = controls
                    .child(self.button("Edit", edit("indexer", item)))
                    .child(self.button("Remove", confirm("Remove this source?", remove(url))));
            }
            sources = sources.child(controls);
        }
        sources = sources.child(row().child(self.button("Add Torznab source", edit("indexer", &Value::Null))));
        let mut devices = group("Pair a phone").child(self.label(
            "Open one of these addresses on the same network or scan the QR code in TV mode.",
        ));
        for address in list(&data["addresses"]).iter().filter_map(Value::as_str) {
            devices = devices.child(title(address));
        }
        devices = devices.child(self.label("Can’t connect? Check Local Network permission and make sure both devices are on the same Wi-Fi or LAN."))
            .child(self.label(format!("Guest   {}   ·   Play, queue and request until restart or 12 hours.", text(&data["folders"],"guest"))))
            .child(self.label(format!("Household   {}   ·   Also approve downloads for 90 days.", text(&data["folders"],"household"))))
            .child(row().flex_wrap()
                .child(self.label("Owner   ·   Manage settings and paired devices for 90 days."))
                .when(self.d.show_owner_code, |r| r.child(title(&self.d.services.owner_code)))
                .child(self.button(if self.d.show_owner_code { "Hide owner code" } else { "Show owner code" }, Action::ToggleOwnerCode)))
            .child(row().flex_wrap().when(self.d.tv_mode(), |r| r.child(self.button("TV mode", Action::Theatre))).child(self.button(
                "Forget all remotes",confirm("Revoke every paired phone and browser?", Action::Forget))));
        let mut navigation = row().flex_wrap();
        // General holds TV mode and the player, so it needs a tab of its own
        // rather than appearing only while no other tab is open.
        if !self.d.welcome {
            navigation = navigation.child(self.choice("General", self.d.setup.is_none(), Action::Setup(None)));
        }
        for label in ["Library", "YouTube", "Downloads", "Pair phone"] {
            navigation = navigation.child(self.choice(label, self.d.setup == Some(label), Action::Setup(Some(label))));
        }
        let mut body = column();
        if self.d.welcome {
            body = body
                .child(self.label(
                    "Start with a file or a YouTube link. Everything here is optional and available later in Settings.",
                ))
                .child(
                    row()
                        .flex_wrap()
                        .child(self.primary(
                            if self.d.setup.is_none() { "Skip setup" } else { "Done" },
                            Action::Finish,
                        ))
                        .child(self.button("Open file…", Action::File))
                        .when(self.d.tv_mode(), |r| r.child(self.button("TV mode", Action::Theatre))),
                );
        }
        body = body.child(navigation);
        let prefs = &self.d.preferences;
        match self.d.setup {
            Some("Downloads") => {
                let mut seed = row().flex_wrap().child(self.label("Seed after download"));
                for h in [1,6,24,72] {
                    seed = seed.child(self.choice(format!("{h} h"), prefs["seedHours"].as_i64().unwrap_or(24) == h, Action::Pref("seedHours",json!(h))));
                }
                let mut reserve = row().flex_wrap().child(self.label("Keep free"));
                for gb in [2,5,10,25,50] {
                    reserve = reserve.child(self.choice(format!("{gb} GiB"),prefs["reserve"].as_i64().unwrap_or(5) == gb, Action::Pref("reserve",json!(gb))));
                }
                body.child(network).child(self.label("Choose which sources to search. New sources are off until enabled."))
                    .child(sources).child(group("Download limits · apply on restart").child(seed).child(reserve))
            }
            Some("YouTube") => body.child(self.label("Sign in only if you want personalized recommendations.")).child(account),
            Some("Pair phone") if !self.d.tv_mode() => body.child(
                group("Remote control is off")
                    .child(self.label("Turn TV mode on to pair phones and let them, browsers and assistants control Lichtsaal. Phones you paired before stay paired."))
                    .child(row().flex_wrap().child(self.button("Turn TV mode on", Action::Pref("tvMode", json!(true)))).child(self.button(
                        "Forget all remotes", confirm("Revoke every paired phone and browser?", Action::Forget)))),
            ),
            Some("Pair phone") => body.child(devices),
            Some("Library") => {
                let mut languages = row().flex_wrap().child(self.label("TMDB language · applies on restart"));
                for lang in ["System","en-US","de-DE","fr-FR","es-ES","it-IT","ja-JP"] {
                    languages = languages.child(self.choice(lang,prefs["language"].as_str().unwrap_or("System")==lang,Action::Pref("language",json!(lang))));
                }
                if data["player"] == "builtin" {
                    body = body.child(self.folders(&data["folders"])).children(self.suggestions());
                }
                else { body = body.child(self.label("Switch to the built-in player to add media folders.")); }
                let auto = prefs["autoMatch"] == true;
                body = body.child(group("Watch progress").child(self.label("Backups include local titles and positions. Merging keeps the newest entry for each title."))
                    .child(row().flex_wrap().child(self.button("Back up…",Action::Backup(false))).child(self.button("Merge backup…",Action::Backup(true)))));
                body.child(catalog.child(languages)
                    .child(self.label("Optional matching sends untagged titles and years to the catalog. Only a single exact match is used."))
                    .child(row().child(self.choice(if auto {"Automatic matching on"} else {"Match by title and year"},auto,Action::Pref("autoMatch",json!(!auto))))))

            }
            _ if self.d.welcome => body
                .children(self.suggestions().filter(|_| data["player"] == "builtin"))
                .child(self.label("Choose Library to add movies and shows, or Pair phone to use a browser as your remote. You only need a VPN for downloads.")),
            _ => {
                let automatic = prefs["autoUpdate"] == true;
                let update = &self.page.update_state;
                let mut buttons = row().flex_wrap()
                    .child(self.choice("Automatic updates", automatic, Action::Pref("autoUpdate", json!(!automatic))))
                    .child(self.button("Check now", Action::CheckUpdate));
                if let crate::desktop::updates::State::Ready(pkg) = update {
                    buttons = if pkg.restart() {
                        let label = if self.d.playing { "Update after playback" } else { "Update and restart" };
                        buttons.child(self.primary(label, Action::InstallUpdate))
                    } else {
                        buttons.child(self.primary("Install update…", confirm(
                            "Quit Lichtsaal and open the verified installer? Playback and the remote will stop.", Action::InstallUpdate)))
                    };
                }
                #[cfg(target_os = "macos")]
                if matches!(update, crate::desktop::updates::State::Waiting(_)) {
                    buttons = buttons.child(self.button("Cancel restart", Action::InstallUpdate));
                }
                let mut about = group("Lichtsaal").child(row().flex_wrap()
                    .child(self.label(format!("Version {}",env!("CARGO_PKG_VERSION"))))
                    .child(self.button("Copy diagnostics",Action::Diagnostics))
                    .child(self.button("View releases ↗",Action::Visit("https://github.com/Krydix/Lichtsaal/releases"))))
                    .child(buttons)
                    .child(self.label(if option_env!("LICHTSAAL_UPDATE_PUBLIC_KEY").is_some_and(|s| !s.is_empty()) {
                        "Check GitHub at startup and daily. Signed updates download in the background. You choose when to install."
                    } else {
                        "Check GitHub at startup and daily. This build only announces new releases."
                    }));
                let yt = &data["ytDlp"];
                if let Some(active) = yt["active"].as_str() {
                    let detail = if yt["checking"] == true {
                        "checking…".to_owned()
                    } else if yt["active"] != yt["bundled"] {
                        format!("updated from {}", text(yt, "bundled"))
                    } else if yt["enabled"] == true {
                        "updates automatically".to_owned()
                    } else {
                        "updates with the app".to_owned()
                    };
                    let mut line = row().flex_wrap().child(self.label(format!("yt-dlp {active} · {detail}")));
                    if yt["enabled"] == true {
                        line = line.child(self.button("Update yt-dlp now", Action::UpdateYtDlp));
                    }
                    about = about.child(line);
                }
                let playback = self.d.diagnostics.snapshot();
                if let (Some(w), Some(h)) = (playback["width"].as_i64(), playback["height"].as_i64()) {
                    about = about.child(self.label(format!("Last playback   {w} × {h}   ·   {}   ·   {} output",
                        playback["codec"].as_str().unwrap_or("Unknown codec"),
                        playback["output"].as_str().unwrap_or("Unknown"))));
                }
                let status = update.message();
                if !status.is_empty() { about = about.child(self.label(status)); }
                body.child(self.tv_settings()).child(player).child(about)
            }
        }
    }

    fn tv_settings(&self) -> Div {
        let on = self.d.tv_mode();
        group("TV mode")
            .child(self.label(if on {
                "Lichtsaal opens on the projector with the pairing code, so phones and assistants can control the big screen. Turn this off to use it as a regular desktop app with remote control switched off."
            } else {
                "Lichtsaal is a regular desktop app. Remote control is off: phones, browsers and assistants can’t reach it. Paired phones stay paired and work again once TV mode is back on."
            }))
            .child(
                row()
                    .flex_wrap()
                    .child(self.choice("On", on, Action::Pref("tvMode", json!(true))))
                    .child(self.choice("Off", !on, Action::Pref("tvMode", json!(false))))
                    .map(|r| {
                        if on {
                            r.child(self.button("Open TV mode", Action::Theatre))
                        } else {
                            self.quiet();
                            r
                        }
                    }),
            )
    }

    pub(super) fn tracks(&self) -> Div {
        let data = &self.page.data;
        let option = |value| put("/api/player/options", value);
        // Side by side on wide windows, so every choice fits without scrolling.
        let panel = |name: &str| {
            column()
                .flex_1()
                .min_w(unit(260.))
                .p_5()
                .gap_3()
                .rounded(unit(16.))
                .bg(self.rgb(PANEL))
                .border(unit(1.))
                .border_color(self.rgba(0xffffff0e))
                .child(title(name))
        };
        let mut speed = row().flex_wrap();
        for rate in [0.5, 0.75, 1., 1.25, 1.5, 1.75, 2.] {
            speed = speed.child(self.choice(
                format!("{rate}×"),
                data["speed"].as_f64() == Some(rate),
                option(json!({"kind":"speed","speed":rate})),
            ));
        }
        let mut body = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_4()
            .child(panel("Speed").child(speed));
        for (kind, name) in [("audio", "Audio"), ("sub", "Subtitles")] {
            let tracks: Vec<_> = list(&data["tracks"]).iter().filter(|v| v["kind"] == kind).collect();
            if tracks.is_empty() {
                continue;
            }
            let active = tracks.iter().any(|t| t["selected"] == true);
            let mut chips = row().flex_wrap();
            if kind == "sub" {
                chips = chips.child(self.choice("Off", !active, option(json!({"kind":"sub","id":null}))));
            }
            for t in tracks {
                let language = text(t, "language");
                let title = text(t, "title");
                let desc = match (language.is_empty(), title.is_empty()) {
                    (false, false) => format!("{title} · {language}"),
                    (false, true) => language.to_owned(),
                    (true, false) => title.to_owned(),
                    (true, true) => format!("Track {}", t["id"]),
                };
                chips = chips.child(self.choice(
                    desc,
                    t["selected"] == true,
                    option(json!({"kind":kind,"id":t["id"]})),
                ));
            }
            let mut choices = panel(name).child(chips);
            if kind == "sub" && active {
                let scale = data["subtitleSize"].as_f64().unwrap_or(1.);
                let delay = data["subtitleDelay"].as_f64().unwrap_or(0.);
                choices = choices
                    .child(
                        row()
                            .mt_2()
                            .child(self.label(format!("Size  {scale:.1}×")).w(unit(110.)))
                            .child(self.button("−", option(json!({"kind":"subtitlesize","scale":scale-0.1}))))
                            .child(self.button("+", option(json!({"kind":"subtitlesize","scale":scale+0.1})))),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .child(self.label(format!("Delay  {delay:.2} s")).w(unit(110.)))
                            .child(self.button("−0.25", option(json!({"kind":"subtitledelay","seconds":delay-0.25}))))
                            .child(self.button("+0.25", option(json!({"kind":"subtitledelay","seconds":delay+0.25}))))
                            .child(self.button("Reset", option(json!({"kind":"subtitledelay","seconds":0})))),
                    );
            }
            body = body.child(choices);
        }
        body
    }
}
