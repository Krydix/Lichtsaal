//! Settings: a list of categories beside grouped cards, one setting per row
//! with its name and explanation on the left and its control on the right.
//! A row only shows its current value: on or off is a switch, and one choice
//! out of several is a menu, however few there are.
use super::*;
use crate::desktop::languages;

const FOLDER: &str = "M3 7h7l2 2h9v10H3z";

/// Categories by the name kept in `Desktop::setup`, with their icon. The
/// first one has no name: General, or the welcome page on a first launch.
const TABS: [(Option<&str>, &str); 6] = [
    (None, "M4 7h9 M17 7h3 M4 17h3 M11 17h9 M13 5v4h4V5z M7 15v4h4v-4z"),
    (Some("Playback"), "M3 5h18v14H3z M10 9l5 3-5 3z"),
    (Some("Library"), FOLDER),
    (Some("YouTube"), "M2 5Q12 3 22 5v14Q12 21 2 19z M10 9l5 3-5 3z"),
    (Some("Downloads"), "M12 4v11 M7 11l5 5 5-5 M5 20h14"),
    (Some("Pair phone"), "M7 2h10v20H7z M11 18h2"),
];

/// The category an update restart left open.
#[cfg(any(target_os = "macos", test))]
pub(in crate::desktop) fn tab(name: &str) -> Option<&'static str> {
    TABS.iter().filter_map(|(tab, _)| *tab).find(|tab| *tab == name)
}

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
fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
fn ago(seconds: u64) -> String {
    match seconds {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=172_799 => format!("{} h ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86_400),
    }
}
/// Names the file manager as the system does.
const BROWSE: &str = if cfg!(target_os = "macos") {
    "Open in Finder"
} else if cfg!(windows) {
    "Open in Explorer"
} else {
    "Open folder"
};
fn controls() -> Div {
    row().flex_wrap()
}

impl Ui<'_, '_> {
    /// A titled card. Its rows are parted by hairlines.
    fn section(&self, name: &str, rows: Vec<Div>) -> Div {
        let mut card = div()
            .flex()
            .flex_col()
            .rounded(unit(16.))
            .bg(self.rgb(PANEL))
            .border(unit(1.))
            .border_color(self.rgba(0xffffff0e));
        for (i, line) in rows.into_iter().enumerate() {
            card = card.child(line.when(i > 0, |r| r.border_t(unit(1.)).border_color(self.rgba(0xffffff0e))));
        }
        column()
            .gap_2()
            .when(!name.is_empty(), |c| {
                c.child(div().px_1().text_size(unit(15.)).font_weight(FontWeight::BOLD).child(name.to_owned()))
            })
            .child(card)
    }

    /// One setting. The control moves below the text when the row is too narrow.
    fn setting(&self, name: impl Into<String>, note: impl Into<String>, control: impl IntoElement) -> Div {
        let note = note.into();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_6()
            .gap_y_3()
            .px_5()
            .py_3()
            .min_h(unit(62.))
            .child(
                column()
                    .gap_1()
                    .flex_1()
                    .min_w(unit(230.))
                    .child(div().text_size(unit(14.)).font_weight(FontWeight::SEMIBOLD).child(name.into()))
                    .when(!note.is_empty(), |c| c.child(self.label(note).line_height(unit(19.)))),
            )
            .child(control)
    }

    /// A row of plain explanation.
    fn note(&self, words: impl Into<String>) -> Div {
        div().px_5().py_3().child(self.label(words).line_height(unit(19.)))
    }

    fn switch(&self, on: bool, action: Action) -> Stateful<Div> {
        // The ring that marks keyboard focus sits clear of the track.
        self.click(action).flex_none().p(unit(2.)).rounded_full().child(
            div()
                .w(unit(44.))
                .h(unit(26.))
                .p(unit(3.))
                .flex()
                .when(on, |d| d.justify_end())
                .rounded_full()
                .bg(self.rgb(if on { ACCENT } else { 0x343b44 }))
                .child(div().size(unit(20.)).rounded_full().bg(self.rgb(0xffffff))),
        )
    }

    /// The current choice, opening a menu with the others. The list is only
    /// built when the menu opens.
    fn picker(
        &self,
        current: impl Into<String>,
        options: impl Fn(&Desktop) -> Vec<Choice> + 'static,
    ) -> Stateful<Div> {
        let id = self.id.get();
        self.control()
            .flex_none()
            .w(unit(MENU))
            .h(unit(38.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .rounded(unit(12.))
            .bg(self.rgb(SURFACE))
            .border_color(self.rgba(LINE))
            .text_size(unit(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|s| s.bg(self.rgb(RAISED)))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(self.cx.listener(move |v, _: &gpui::ClickEvent, window, cx| {
                let options = options(v);
                v.open_picker(id, options, window, cx);
            }))
            .child(div().flex_1().min_w_0().truncate().child(current.into()))
            .child(self.tinted("M7 10l5 5 5-5", DIM))
    }

    /// The categories, beside the page or across its top in a narrow window.
    pub(super) fn settings_tabs(&self, wide: bool) -> Div {
        let update = matches!(self.page.update_state, updates::State::Available(_) | updates::State::Ready(_));
        let mut tabs = if wide {
            column().w(unit(200.)).gap_1()
        } else {
            row().flex_wrap().gap_1()
        };
        for (key, icon) in TABS {
            let active = self.d.setup == key;
            let name = key.unwrap_or(if self.d.welcome { "Get started" } else { "General" });
            tabs = tabs.child(
                self.click(Action::Setup(key))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .h(unit(40.))
                    .px_3()
                    .rounded(unit(11.))
                    .text_size(unit(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.rgb(if active { TEXT } else { DIM }))
                    .map(|d| {
                        if active {
                            d.bg(self.rgba(0xffffff1a))
                        } else {
                            d.hover(|s| s.text_color(self.rgb(TEXT)).bg(self.rgba(0xffffff0d)))
                        }
                    })
                    .child(self.tinted(icon, if active { 0xff6b7e } else { DIM }))
                    .child(name)
                    // The update waits under General.
                    .when(update && key.is_none(), |d| {
                        d.child(spacer()).child(div().size(unit(8.)).rounded_full().bg(self.rgb(0xff6b7e)))
                    }),
            );
        }
        tabs
    }

    pub(super) fn form(&self, form: &Form) -> Div {
        let mut body = column()
            .w_full()
            .max_w(unit(560.))
            .p_5()
            .bg(self.rgb(PANEL))
            .rounded(unit(16.))
            .border(unit(1.))
            .border_color(self.rgba(0xffffff0e))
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
            body = body.child(
                column().gap(unit(6.)).child(self.label(*name)).child(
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
                    .rounded(unit(10.))
                    .h(unit(40.))
                    .px_3(),
                ),
            );
        }
        body.when(form.kind == "indexer", |b| {
            b.child(row().child(div().flex_1().child("Search this source")).child(self.switch(form.enabled, Action::Toggle)))
        })
        .child(
            row()
                .flex_wrap()
                .mt_2()
                .when(form.kind == "kodi", |r| {
                    r.when(matches!(self.d.location.page, Page::Main(Settings)), |r| {
                        r.child(self.button("Find devices", Action::Open(Page::Devices)))
                    })
                    .child(self.button("Test connection", Action::Save(true)))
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
            return Some(self.section("Found on this computer", vec![self.note("Looking for movies and shows…")]));
        }
        let picks: Vec<_> = list(&self.page.found["items"]).iter().filter_map(|i| Some((i, pick(i)?))).collect();
        if picks.is_empty() {
            return None;
        }
        let all: Vec<(FolderKind, PathBuf)> = picks.iter().map(|(_, pick)| pick.clone()).collect();
        let mut rows = vec![if all.len() > 1 {
            self.setting(
                format!("{} folders with movies or shows", all.len()),
                "Lichtsaal only reads them, so other media apps can keep using them.",
                self.primary(format!("Add all {}", all.len()), Action::EditFolder(FolderEdit::AddMany(all.clone()))),
            )
        } else {
            self.note("Lichtsaal only reads this folder, so other media apps can keep using it.")
        }];
        for (item, (kind, path)) in picks {
            let names: Vec<_> = list(&item["names"]).iter().filter_map(Value::as_str).collect();
            let origins: Vec<_> =
                list(&item["origins"]).iter().filter_map(Value::as_str).filter(|o| *o != "Common folder").collect();
            let mut from = count(item["entries"].as_u64().unwrap_or_default(), "item", "items");
            if !origins.is_empty() {
                from = format!("{from} · In {}", origins.join(", "));
            }
            if !names.is_empty() {
                from = format!("{from} as “{}”", names.join("”, “"));
            }
            let kind_name = if kind == FolderKind::Movies { "Movies" } else { "TV Shows" };
            rows.push(self.setting(
                format!("{kind_name} · {}", path.display()),
                from,
                self.button("Add", Action::EditFolder(FolderEdit::Add(kind, path))),
            ));
        }
        Some(self.section("Found on this computer", rows))
    }

    fn folders(&self, data: &Value) -> Div {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut rows = vec![];
        for (kind, name, key) in [
            (FolderKind::Movies, "Movies", "movies"),
            (FolderKind::TvShows, "TV Shows", "tvshows"),
        ] {
            let sources: Vec<_> =
                list(&data["sources"]).iter().enumerate().filter(|(_, item)| item["kind"] == key).collect();
            let mut block = column().gap_2().px_5().py_3().child(
                row()
                    .min_h(unit(38.))
                    .child(div().flex_1().text_size(unit(14.)).font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(self.button("Add folder…", Action::ChooseFolder(Some(kind)))),
            );
            if sources.is_empty() {
                block = block.child(self.label("No folders yet."));
            }
            for (index, source) in sources {
                let path = text(source, "path");
                let online = source["online"] == true;
                block = block.child(
                    row()
                        .gap_3()
                        .pl_3()
                        .pr(unit(3.))
                        .h(unit(44.))
                        .rounded(unit(11.))
                        .bg(self.rgba(0xffffff08))
                        // Phones only see this number, never the path.
                        .child(self.label(format!("{}", index + 1)))
                        .child(div().min_w_0().flex_1().truncate().text_size(unit(13.)).child(path.to_owned()))
                        .child(if online {
                            self.label(count(source["count"].as_u64().unwrap_or_default(), "title", "titles"))
                        } else {
                            self.label("Offline").text_color(self.rgb(0xff8494))
                        })
                        .when(online, |r| {
                            r.child(self.icon_button(FOLDER, BROWSE, Action::Browse(path.into())))
                        })
                        .child(self.button(
                            "Remove",
                            confirm(
                                "Remove this source? Files and watch history will be kept.",
                                Action::EditFolder(FolderEdit::Remove(path.into())),
                            ),
                        )),
                );
            }
            rows.push(block);
        }
        rows.push(self.setting(
            "Look for new files",
            format!(
                "Last scan {}. Lichtsaal only reads these folders. Paired devices can browse their titles.",
                ago(now.saturating_sub(data["scanned"].as_u64().unwrap_or(now)))
            ),
            self.button("Scan library", post("/api/kodi/scan", Value::Null)),
        ));
        self.section("Folders", rows)
    }

    fn storage(&self, data: &Value) -> Div {
        let mut note = text(data, "managed").to_owned();
        if data["managedOnline"] == false {
            note.push_str(" · Offline");
        }
        let overridden = data["overridden"] == true;
        let control = if overridden {
            self.label("Set by environment").into_any_element()
        } else if data["pending"].is_string() {
            self.button("Cancel change", Action::EditFolder(FolderEdit::CancelStorage)).into_any_element()
        } else {
            self.button("Change…", Action::ChooseFolder(None)).into_any_element()
        };
        if !overridden && !data["pending"].is_string() {
            note.push_str("\nChoose an empty folder to change it.");
        }
        let mut rows = vec![self.setting(
            "Downloads and imports",
            note,
            controls()
                .when(data["managedOnline"] != false, |r| {
                    r.child(self.button(BROWSE, Action::Browse(text(data, "managed").into())))
                })
                .child(control),
        )];
        if let Some(next) = data["pending"].as_str().filter(|_| !overridden) {
            rows.push(self.note(format!("Moves to {next} after a restart, when storage is online and downloads are idle.")));
        }
        self.section("Storage", rows)
    }

    fn playback(&self) -> Vec<Div> {
        let data = &self.page.data;
        let kodi = data["player"] == "kodi";
        // Kodi can only be chosen once it is configured.
        let ready = data["kodiConfigured"] != false || kodi;
        const HERE: &str = if cfg!(target_os = "macos") { "This Mac" } else { "This computer" };
        let mut player = vec![
            self.setting(
                "Play on",
                "",
                self.picker(if kodi { "Kodi" } else { HERE }, |d| {
                    let data = &d.live.data;
                    let player = |name, key| {
                        Choice::new(name, data["player"] == key, put("/api/player", json!({"player":key})))
                    };
                    let mut choices = vec![player(HERE, "builtin")];
                    if data["kodiConfigured"] != false || data["player"] == "kodi" {
                        choices.push(player("Kodi", "kodi"));
                    } else {
                        choices.push(Choice::new("Set up Kodi…", false, edit("kodi", &data["kodi"])));
                    }
                    choices
                }),
            ),
        ];
        if ready {
            player.push(self.setting(
                "Kodi",
                text(&data["kodi"], "address"),
                self.button("Change…", edit("kodi", &data["kodi"])),
            ));
        }

        let prefs = &data["languages"]["preferences"];
        let save = |prefs: &Value, key: &str, value: &str| {
            let mut next = prefs.clone();
            next[key] = json!(value);
            put("/api/settings/languages", next)
        };
        let language = |key: &'static str| {
            self.picker(languages::name(text(prefs, key)), move |d| {
                let data = &d.live.data["languages"];
                let prefs = &data["preferences"];
                let codes = list(&data["codes"]).iter().filter_map(Value::as_str);
                let mut choices = languages::sorted(codes);
                if key == "audio" {
                    choices.insert(0, ("original", languages::name("original")));
                }
                choices
                    .into_iter()
                    .map(|(code, name)| Choice::new(name, prefs[key] == code, save(prefs, key, code)))
                    .collect()
            })
        };
        let mode = text(prefs, "subtitles");
        let mut spoken = vec![
            self.setting("Audio language", "Applies from the next movie or episode.", language("audio")),
            self.setting(
                "Subtitles",
                match mode {
                    "off" => "Never shown unless you turn them on while watching.",
                    "always" => "Shown whenever the title has them.",
                    _ => "Shown when the audio is in another language, and for foreign dialogue.",
                },
                self.picker(MODES.iter().find(|(id, _)| *id == mode).map_or(mode, |(_, name)| name), move |d| {
                    let prefs = &d.live.data["languages"]["preferences"];
                    MODES
                        .iter()
                        .map(|(id, name)| Choice::new(*name, prefs["subtitles"] == *id, save(prefs, "subtitles", id)))
                        .collect()
                }),
            ),
        ];
        if mode != "off" {
            spoken.push(self.setting("Subtitle language", "", language("subtitleLanguage")));
        }

        let quality = self.setting(
            "Highest quality",
            "Automatic follows your display, up to 4K.",
            self.picker(
                QUALITIES.iter().find(|(max, _)| data["options"]["maxHeight"] == *max).map_or("Choose…", |(_, name)| name),
                |d| {
                    let current = &d.live.data["options"]["maxHeight"];
                    QUALITIES
                        .iter()
                        .map(|(max, name)| {
                            Choice::new(*name, *current == *max, put("/api/settings/quality", json!({"maxHeight":max})))
                        })
                        .collect()
                },
            ),
        );
        vec![
            self.section("Player", player),
            self.section("Languages", spoken),
            self.section("YouTube", vec![quality]),
        ]
    }

    fn library_settings(&self) -> Vec<Div> {
        let data = &self.page.data;
        let prefs = &self.d.preferences;
        let mut body = vec![];
        if data["player"] == "builtin" {
            body.push(self.folders(&data["folders"]));
            body.extend(self.suggestions());
            body.push(self.storage(&data["folders"]));
        } else {
            body.push(self.section(
                "Folders",
                vec![self.note("Kodi brings its own library. Play on this computer to add media folders here.")],
            ));
        }

        let tmdb = "/api/media/v1/settings/tmdb";
        let configured = data["tmdb"]["configured"] == true;
        let language = prefs["language"].as_str().unwrap_or("System");
        let auto = prefs["autoMatch"] == true;
        body.push(self.section(
            "Artwork and descriptions",
            vec![
                self.setting(
                    "TMDB",
                    if configured { "Connected." } else { "Optional. A free token adds richer artwork and descriptions." },
                    controls()
                        .when(configured, |r| {
                            r.child(self.button("Test", test(format!("{tmdb}/test"))))
                                .child(self.button("Remove", confirm("Remove the saved TMDB token?", remove(tmdb))))
                        })
                        .child(self.button(
                            if configured { "Replace token…" } else { "Add token…" },
                            edit("tmdb", &Value::Null),
                        )),
                ),
                self.setting(
                    "Language",
                    "Applies after a restart.",
                    self.picker(REGIONS.iter().find(|(id, _)| *id == language).map_or(language, |(_, name)| name), |d| {
                        let current = d.preferences["language"].as_str().unwrap_or("System");
                        REGIONS
                            .iter()
                            .map(|(id, name)| Choice::new(*name, current == *id, Action::Pref("language", json!(id))))
                            .collect()
                    }),
                ),
                self.setting(
                    "Match by title and year",
                    "Looks up files without tags in the online catalog. Only a single exact match is used.",
                    self.switch(auto, Action::Pref("autoMatch", json!(!auto))),
                ),
            ],
        ));
        body.push(self.section(
            "Watch progress",
            vec![self.setting(
                "Backup",
                "Holds local titles and positions. Merging keeps the newest entry for each title.",
                controls()
                    .child(self.button("Merge backup…", Action::Backup(true)))
                    .child(self.button("Back up…", Action::Backup(false))),
            )],
        ));
        body
    }

    fn account(&self) -> Div {
        let data = &self.page.data;
        if data["account"]["connected"] == true {
            let label = text(&data["account"], "label");
            return self.section(
                "Account",
                vec![self.setting(
                    if label.is_empty() { "Connected" } else { label },
                    "Videos load as you, and Home shows your recommendations.",
                    self.button("Disconnect", confirm("Remove the YouTube session?", remove("/api/account/session"))),
                )],
            );
        }
        if data["browser"]["ready"] == true {
            return self.section(
                "Account",
                vec![self.setting(
                    "Chrome is open",
                    "Sign in to YouTube in that window, then finish here.",
                    controls()
                        .child(self.button("Close sign-in window", remove("/api/account/browser")))
                        .child(self.primary("Finish connecting", post("/api/account/browser/complete", Value::Null))),
                )],
            );
        }
        let mut rows = vec![self.note(
            "Optional. YouTube works without an account. Signing in adds your recommendations. Your session stays on this computer.",
        )];
        for browser in list(&data["imports"]["browsers"]) {
            let name = text(browser, "name");
            rows.push(self.setting(
                format!("Use your {name} sign-in"),
                format!("Takes over the YouTube session you already have in {name}."),
                self.button(
                    "Connect",
                    confirm(
                        "Use this browser’s YouTube session on this computer?",
                        post("/api/account/import", json!({"browser":browser["id"]})),
                    ),
                ),
            ));
        }
        rows.push(self.setting(
            "Sign in with Chrome",
            "Opens a separate Chrome window for the sign-in.",
            self.button("Sign in", post("/api/account/browser/start", Value::Null)),
        ));
        self.section("Account", rows)
    }

    fn vpn(&self) -> Div {
        let vpn = &self.page.data["vpn"];
        let configured = vpn["configured"] == true;
        let open = vpn["gateOpen"] == true;
        let mut detail = vec![];
        if open {
            detail.push(text(vpn, "server").to_owned());
            if let Some(country) = vpn["exitCountry"].as_str() {
                detail.push(format!("Exit country {country}"));
            }
            detail.push(text(vpn, "tunnelIp").to_owned());
        } else {
            detail.push(text(vpn, "reason").to_owned());
        }
        let mut technical = vec![];
        if let Some(seconds) = vpn["verifiedSecsAgo"].as_u64() {
            technical.push(format!("Last successful check {}", ago(seconds)));
        }
        if let Some(mtu) = vpn["mtu"].as_u64() {
            let small = if vpn["reducedMtu"] == true { ", smaller packets for NordVPN" } else { "" };
            technical.push(format!("Tunnel MTU {mtu} bytes{small}"));
        }
        let join = |mut parts: Vec<String>| {
            parts.retain(|part| !part.is_empty());
            parts.join(" · ")
        };
        let status = self
            .setting(
                if open { "Verified" } else { "Downloads paused" },
                join(detail),
                controls().when(configured, |r| {
                    r.child(self.button("Remove", confirm("Remove the VPN and block downloads?", remove("/api/vpn/config"))))
                        .child(self.button("Reconnect and verify", post("/api/vpn/reconnect", Value::Null)))
                }),
            )
            .map(|line| {
                // The dot sits before the text without taking part in the wrap.
                line.relative().pl(unit(42.)).child(
                    div()
                        .absolute()
                        .left(unit(20.))
                        .top(unit(20.))
                        .size(unit(10.))
                        .rounded_full()
                        .bg(self.rgb(if open { GOOD } else { 0xffc65c })),
                )
            });
        let mut rows = vec![status];
        let technical = join(technical);
        if !technical.is_empty() {
            rows.push(self.note(technical));
        }
        let guide = self.d.guide.map(|i| &setup::GUIDES[i]);
        rows.push(self.setting(
            if configured { "Change VPN" } else { "Set up a VPN" },
            "Only downloads and release searches use it. Playback and YouTube keep your regular connection.",
            self.picker(guide.map_or("Choose a provider", |g| g.name), |d| {
                setup::GUIDES
                    .iter()
                    .enumerate()
                    .map(|(i, guide)| Choice::new(guide.name, d.guide == Some(i), Action::Guide(i)))
                    .collect()
            }),
        ));
        if let Some(guide) = guide {
            let nord = guide.name == "NordVPN";
            let mut steps = column().px_5().py_4().gap_3().child(div().line_height(unit(21.)).child(guide.instructions));
            let mut actions = controls();
            if nord {
                actions = actions.child(self.primary("Enter token", edit("nordvpn", &Value::Null)));
            }
            actions = actions
                .child(if nord {
                    self.button("Import .conf…", Action::ImportVpn)
                } else {
                    self.primary("Import .conf…", Action::ImportVpn)
                })
                .child(self.button("Paste profile", edit("wireguard", &Value::Null)));
            if !guide.site.is_empty() {
                actions = actions.child(self.button(format!("Open {} ↗", guide.name), Action::Visit(guide.site)));
            }
            let keys = if cfg!(target_os = "macos") {
                "Keys are saved in Keychain."
            } else if cfg!(windows) {
                "Windows encrypts the keys for your user account."
            } else {
                "Keys are stored in a private file in your user account."
            };
            steps = steps
                .child(actions)
                .child(self.label(format!(
                    "Select up to eight .conf files for automatic fallback. Saving replaces the current VPN and starts verification. {keys}"
                )).line_height(unit(19.)))
                .child(self.label(
                    "Verification compares your normal IP and tunnel IP using ipify, icanhazip or ifconfig.me. Downloads stay blocked until they differ.",
                ).line_height(unit(19.)));
            rows.push(steps);
        }
        self.section("VPN", rows)
    }

    fn sources(&self) -> Div {
        let data = &self.page.data;
        let manual = data["downloads"]["releasePicker"] == "manual";
        let mut rows = vec![self.setting(
            "Pick releases automatically",
            if manual {
                "You choose from the list of releases for every request."
            } else {
                "Lichtsaal takes the best balance of quality and seeders."
            },
            self.switch(
                !manual,
                put("/api/media/v1/settings/downloads", json!({"releasePicker": if manual { "auto" } else { "manual" }})),
            ),
        )];
        for item in list(&data["sources"]["items"]) {
            let id = encode(text(item, "id"));
            let root = "/api/media/v1/settings/indexers";
            let url = format!("{root}/{id}");
            let enabled = item["enabled"] == true;
            // A source that is off has nothing to test, but later controls keep
            // the same focus ids.
            let check = if enabled {
                self.button("Test", test(format!("{url}/test")))
            } else {
                self.quiet()
            };
            let builtin = item["type"] == "builtin";
            rows.push(self.setting(
                text(item, "name"),
                match (builtin, enabled) {
                    (true, _) => "",
                    (false, true) => text(item, "baseUrl"),
                    (false, false) => "Off. Edit it to search this source again.",
                },
                if builtin {
                    row().gap_4().child(check).child(self.switch(
                        enabled,
                        put(&format!("{root}/builtin/{id}"), json!({"enabled":!enabled})),
                    ))
                } else {
                    controls()
                        .child(check)
                        .child(self.button("Edit…", edit("indexer", item)))
                        .child(self.button("Remove", confirm("Remove this source?", remove(url))))
                },
            ));
        }
        rows.push(self.setting(
            "Your own source",
            "Any Torznab address, such as Prowlarr or Jackett.",
            self.button("Add source…", edit("indexer", &Value::Null)),
        ));
        self.section("Release sources", rows)
    }

    fn limits(&self) -> Div {
        let prefs = &self.d.preferences;
        let options = |key: &'static str, fallback: i64, name: fn(i64) -> String, values: &'static [i64]| {
            self.picker(name(prefs[key].as_i64().unwrap_or(fallback)), move |d| {
                let current = d.preferences[key].as_i64().unwrap_or(fallback);
                values.iter().map(|&n| Choice::new(name(n), current == n, Action::Pref(key, json!(n)))).collect()
            })
        };
        let hours = |n: i64| match n {
            72 => "3 days".to_owned(),
            n => count(n as u64, "hour", "hours"),
        };
        self.section(
            "Limits",
            vec![
                self.setting("Keep sharing", "How long to seed a finished download.", options("seedHours", 24, hours, &[1, 6, 24, 72])),
                self.setting("Keep free", "Downloads stop before the disk gets fuller.", options("reserve", 5, |n| format!("{n} GiB"), &[2, 5, 10, 25, 50])),
                self.note("Limits apply after a restart."),
            ],
        )
    }

    fn phones(&self) -> Vec<Div> {
        let forget = || self.button("Forget all", confirm("Revoke every paired phone and browser?", Action::Forget));
        if !self.d.tv_mode() {
            return vec![self.section(
                "Remote control is off",
                vec![
                    self.setting(
                        "TV mode",
                        "Turn it on to let phones, browsers and assistants control Lichtsaal.",
                        self.switch(false, Action::Pref("tvMode", json!(true))),
                    ),
                    self.setting("Paired devices", "Phones you paired before stay paired.", forget()),
                ],
            )];
        }
        let data = &self.page.data;
        let addresses: Vec<_> = list(&data["addresses"]).iter().filter_map(Value::as_str).collect();
        let mut open = column().px_5().py_4().gap_2().child(self.label(if addresses.len() > 1 {
            "Open one of these addresses in the phone’s browser, or scan the QR code in TV mode."
        } else {
            "Open this address in the phone’s browser, or scan the QR code in TV mode."
        }));
        for address in &addresses {
            open = open.child(title(*address));
        }
        let code = |s: &str| title(s).flex_none();
        let show = self.d.show_owner_code;
        vec![
            self.section(
                "Connect",
                vec![
                    open,
                    self.note(
                        "Can’t connect? Check Local Network permission and make sure both devices are on the same Wi-Fi or LAN.",
                    ),
                ],
            ),
            self.section(
                "Pairing codes",
                vec![
                    self.setting(
                        "Guest",
                        "Play, queue and request until restart or for 12 hours.",
                        code(text(&data["folders"], "guest")),
                    ),
                    self.setting(
                        "Household",
                        "Also approve downloads, for 90 days.",
                        code(text(&data["folders"], "household")),
                    ),
                    self.setting(
                        "Owner",
                        "Also manage settings and paired devices, for 90 days.",
                        row()
                            .gap_4()
                            .when(show, |r| r.child(code(&self.d.services.owner_code)))
                            .child(self.button(
                                if show { "Hide owner code" } else { "Show owner code" },
                                Action::ToggleOwnerCode,
                            )),
                    ),
                ],
            ),
            self.section(
                "Paired devices",
                vec![self.setting("Forget all remotes", "Every phone and browser has to pair again.", forget())],
            ),
        ]
    }

    /// The first launch: what is worth setting up, each a step away.
    fn welcome(&self) -> Vec<Div> {
        let go = |name: &str, note: &str, key: &'static str| {
            self.setting(name, note, self.button("Set up", Action::Setup(Some(key))))
        };
        let mut body = vec![self.label(
            "Start with a file or a YouTube link. Everything here is optional and available later in Settings.",
        )];
        body.extend(self.suggestions().filter(|_| self.page.data["player"] == "builtin"));
        body.push(self.section(
            "Make it yours",
            vec![
                go("Library", "Add folders with your movies and shows.", "Library"),
                go("Phone", "Use a phone’s browser as your remote.", "Pair phone"),
                go("YouTube", "Sign in for your own recommendations.", "YouTube"),
                go("Downloads", "Needs a VPN. Nothing else does.", "Downloads"),
            ],
        ));
        body
    }

    fn general(&self) -> Vec<Div> {
        vec![self.tv_settings(), self.updates(), self.support()]
    }

    fn updates(&self) -> Div {
        let data = &self.page.data;
        let automatic = self.d.preferences["autoUpdate"] == true;
        let update = &self.page.update_state;
        let mut buttons = controls().child(self.button("Check now", Action::CheckUpdate));
        if let updates::State::Ready(pkg) = update {
            buttons = if pkg.restart() {
                let label = if self.d.playing { "Update after playback" } else { "Update and restart" };
                buttons.child(self.primary(label, Action::InstallUpdate))
            } else {
                buttons.child(self.primary(
                    "Install update…",
                    confirm(
                        "Quit Lichtsaal and open the verified installer? Playback and the remote will stop.",
                        Action::InstallUpdate,
                    ),
                ))
            };
        }
        #[cfg(target_os = "macos")]
        if matches!(update, updates::State::Waiting(_)) {
            buttons = buttons.child(self.button("Cancel restart", Action::InstallUpdate));
        }
        let mut rows = vec![
            self.setting(format!("Lichtsaal {}", env!("CARGO_PKG_VERSION")), update.message(), buttons),
            self.setting(
                "Automatic updates",
                if option_env!("LICHTSAAL_UPDATE_PUBLIC_KEY").is_some_and(|s| !s.is_empty()) {
                    "Check GitHub at startup and daily. Signed updates download in the background. You choose when to install."
                } else {
                    "Check GitHub at startup and daily. This build only announces new releases."
                },
                self.switch(automatic, Action::Pref("autoUpdate", json!(!automatic))),
            ),
        ];
        let yt = &data["ytDlp"];
        if let Some(active) = yt["active"].as_str() {
            let detail = if yt["checking"] == true {
                "Checking…".to_owned()
            } else if yt["active"] != yt["bundled"] {
                format!("Loads YouTube videos. Updated from {}.", text(yt, "bundled"))
            } else if yt["enabled"] == true {
                "Loads YouTube videos. Updates automatically.".to_owned()
            } else {
                "Loads YouTube videos. Updates with the app.".to_owned()
            };
            rows.push(self.setting(
                format!("yt-dlp {active}"),
                detail,
                controls().when(yt["enabled"] == true, |r| r.child(self.button("Update yt-dlp now", Action::UpdateYtDlp))),
            ));
        }
        self.section("Updates", rows)
    }

    fn support(&self) -> Div {
        let playback = self.d.diagnostics.snapshot();
        let last = match (playback["width"].as_i64(), playback["height"].as_i64()) {
            (Some(w), Some(h)) => format!(
                "Last playback {w} × {h} · {} · {} output",
                playback["codec"].as_str().unwrap_or("Unknown codec"),
                playback["output"].as_str().unwrap_or("Unknown")
            ),
            _ => "Copies system and playback details without titles or paths.".to_owned(),
        };
        self.section(
            "Help",
            vec![
                self.setting("Diagnostics", last, self.button("Copy diagnostics", Action::Diagnostics)),
                self.setting(
                    "Release notes",
                    "Every version and its installers, on GitHub.",
                    self.button("View releases ↗", Action::Visit("https://github.com/Krydix/Lichtsaal/releases")),
                ),
            ],
        )
    }

    fn tv_settings(&self) -> Div {
        let on = self.d.tv_mode();
        let mut rows = vec![self.setting(
            "TV mode",
            if on {
                "Lichtsaal opens on the projector, and phones and assistants can control the big screen. Turn it off for a regular desktop app without remote control."
            } else {
                "Lichtsaal is a regular desktop app, and phones, browsers and assistants can’t reach it. Paired phones work again once TV mode is back on."
            },
            self.switch(on, Action::Pref("tvMode", json!(!on))),
        )];
        if on {
            rows.push(self.setting("Big screen", "Go to the projector now.", self.button("Open TV mode", Action::Theatre)));
        } else {
            // Keep later controls on the same focus ids.
            self.quiet();
        }
        self.section("On the TV", rows)
    }

    pub(super) fn settings(&self) -> Div {
        let sections = match self.d.setup {
            Some("Playback") => self.playback(),
            Some("Library") => self.library_settings(),
            Some("YouTube") => vec![self.account()],
            Some("Downloads") => vec![self.vpn(), self.sources(), self.limits()],
            Some("Pair phone") => self.phones(),
            _ if self.d.welcome => self.welcome(),
            _ => self.general(),
        };
        column().gap(unit(26.)).children(sections)
    }
}

const MODES: [(&str, &str); 3] = [("off", "Off"), ("automatic", "Automatic"), ("always", "Always")];
const QUALITIES: [(i64, &str); 5] = [(0, "Automatic"), (720, "720p"), (1080, "1080p"), (1440, "1440p"), (2160, "4K")];

/// Catalog languages and the names shown for them.
const REGIONS: [(&str, &str); 7] = [
    ("System", "Same as the system"),
    ("en-US", "English"),
    ("de-DE", "German"),
    ("fr-FR", "French"),
    ("es-ES", "Spanish"),
    ("it-IT", "Italian"),
    ("ja-JP", "Japanese"),
];

impl Ui<'_, '_> {
    fn choice(&self, name: impl Into<String>, active: bool, action: Action) -> Stateful<Div> {
        if active {
            self.styled_button(name, action, TEXT, 0xffffff)
                .text_color(self.rgb(INK))
                .focus_visible(|s| s.border_color(self.rgb(ACCENT)))
        } else {
            self.button(name, action)
        }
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

#[test]
fn a_restart_only_reopens_known_categories() {
    assert_eq!(tab("Downloads"), Some("Downloads"));
    assert_eq!(tab("Pair phone"), Some("Pair phone"));
    assert_eq!(tab("Sharing"), None);
}
