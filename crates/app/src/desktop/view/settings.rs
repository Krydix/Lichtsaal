use super::*;

fn edit(kind: &'static str, data: &Value) -> Action {
    Action::Form(Form::new(kind, data))
}
fn test(path: impl Into<String>) -> Action {
    Action::Send("POST", path.into(), Value::Null, After::Test)
}
fn group(name: &str) -> Div {
    column()
        .gap_3()
        .py_4()
        .border_t_1()
        .border_color(rgb(0x303033))
        .child(title(name))
}
impl Ui<'_, '_> {
    fn choice(&self, name: impl Into<String>, active: bool, action: Action) -> Stateful<Div> {
        self.button(name, action).when(active, |s| {
            s.bg(rgb(PAPER))
                .text_color(rgb(0x151515))
                .hover(|s| s.bg(rgb(0xd7d5cf)))
        })
    }
    pub(super) fn form(&self, form: &Form) -> Div {
        let mut body = column()
            .p_4()
            .bg(rgb(0x19191b))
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
            body = body.child(label(*name)).child(
                self.field(
                    Action::Field(i),
                    s,
                    (active && !self.d.selected).then_some(self.d.cursor),
                    *secret,
                )
                .flex()
                .items_center()
                .bg(rgb(0x101012))
                .border_1()
                .border_color(rgb(if active { 0xaaaaaa } else { 0x303033 }))
                .rounded_md()
                .h(px(36.))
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
                .child(label(last).flex_1())
                .child(self.button("Scan library", post("/api/kodi/scan", Value::Null))),
        );
        section = section.child(label(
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
                        .child(label(format!("{}  ·  {path}", index + 1)).min_w_0().flex_1().truncate())
                        .child(label(if source["online"] == true {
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
            storage = storage.child(label("Offline"));
        }
        if data["overridden"] == true {
            storage = storage.child(label("Set by environment"));
        } else if data["pending"].is_string() {
            storage = storage.child(self.button("Cancel change", Action::EditFolder(FolderEdit::CancelStorage)));
        } else {
            storage = storage.child(self.button("Change…", Action::ChooseFolder(None)));
        }
        section = section
            .child(storage)
            .child(label(text(data, "managed")).truncate())
            .child(label(
                "Downloads and imports share this location. Choose an empty folder to change it.",
            ));
        if let Some(next) = data["pending"].as_str().filter(|_| data["overridden"] != true) {
            section = section.child(label(format!(
                "After restart, when storage is online and downloads are idle · {next}"
            )));
        }
        section
    }

    pub(super) fn settings(&self) -> Div {
        let data = &self.d.data;
        let mut player = group("Player").child(
            row()
                .flex_wrap()
                .child(self.choice(
                    "This Mac",
                    data["player"] == "builtin",
                    put("/api/player", json!({"player":"builtin"})),
                ))
                .child(self.choice(
                    "Kodi",
                    data["player"] == "kodi",
                    put("/api/player", json!({"player":"kodi"})),
                ))
                .child(self.button("Configure Kodi", edit("kodi", &data["kodi"])))
                .child(self.button("Discover", Action::Open(Page::Devices))),
        );
        let mut quality = row().flex_wrap().child(label("YouTube quality"));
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
            let mut options = row().flex_wrap().child(label(name));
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
                    .child(label(format!("Connected   {}", text(&data["account"], "label"))))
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
                            "Use this browser’s YouTube session on this Mac?",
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
        let network = group("Download VPN")
            .child(label(if vpn["gateOpen"] == true {
                "Connected and verified".to_owned()
            } else {
                format!("Downloads blocked. {}", text(vpn, "reason"))
            }))
            .child(
                row()
                    .flex_wrap()
                    .child(self.button("NordVPN", edit("nordvpn", &Value::Null)))
                    .child(self.button("WireGuard", edit("wireguard", &Value::Null)))
                    .when(vpn["configured"] == true, |r| {
                        r.child(self.button("Reconnect", post("/api/vpn/reconnect", Value::Null)))
                            .child(self.button(
                                "Remove",
                                confirm("Remove the VPN and block downloads?", remove("/api/vpn/config")),
                            ))
                    }),
            );
        let mut sources = group("Release sources");
        for item in list(&data["sources"]["items"]) {
            let id = encode(text(item, "id"));
            let root = "/api/media/v1/settings/indexers";
            let url = format!("{root}/{id}");
            let enabled = item["enabled"] == true;
            let mut controls = row()
                .flex_wrap()
                .child(div().flex_1().min_w(px(95.)).child(text(item, "name").to_owned()))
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
        let devices = group("Paired devices")
            .child(label(
                "This Mac has administrator access. Restart Lichtsaal to change the pairing codes.",
            ))
            .child(row().child(self.button(
                "Forget all remotes",
                confirm("Revoke every paired phone and browser?", Action::Forget),
            )));
        column()
            .child(player)
            .when(data["player"] == "builtin", |c| c.child(self.folders(&data["folders"])))
            .child(account)
            .child(catalog)
            .child(network)
            .child(sources)
            .child(devices)
    }

    pub(super) fn tracks(&self) -> Div {
        let data = &self.d.data;
        let option = |value| put("/api/player/options", value);
        let mut speed = row().flex_wrap();
        for rate in [0.5, 0.75, 1., 1.25, 1.5, 1.75, 2.] {
            speed = speed.child(self.choice(
                format!("{rate}×"),
                data["speed"].as_f64() == Some(rate),
                option(json!({"kind":"speed","speed":rate})),
            ));
        }
        let mut body = column().child(group("Speed").child(speed));
        for (kind, name) in [("audio", "Audio"), ("sub", "Subtitles")] {
            let tracks: Vec<_> = list(&data["tracks"]).iter().filter(|v| v["kind"] == kind).collect();
            if tracks.is_empty() {
                continue;
            }
            let mut choices = group(name);
            let active = tracks.iter().any(|t| t["selected"] == true);
            if kind == "sub" {
                choices =
                    choices.child(row().child(self.choice("Off", !active, option(json!({"kind":"sub","id":null})))));
            }
            for t in tracks {
                let desc = format!("{}   {}   {}", t["id"], text(t, "language"), text(t, "title"));
                choices = choices.child(row().child(self.choice(
                    desc,
                    t["selected"] == true,
                    option(json!({"kind":kind,"id":t["id"]})),
                )));
            }
            if kind == "sub" && active {
                let scale = data["subtitleSize"].as_f64().unwrap_or(1.);
                let delay = data["subtitleDelay"].as_f64().unwrap_or(0.);
                choices = choices.child(
                    row()
                        .flex_wrap()
                        .child(label(format!("Size  {scale:.1}×")))
                        .child(self.button("−", option(json!({"kind":"subtitlesize","scale":scale-0.1}))))
                        .child(self.button("+", option(json!({"kind":"subtitlesize","scale":scale+0.1}))))
                        .child(label(format!("Delay  {delay:.2} s")))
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
