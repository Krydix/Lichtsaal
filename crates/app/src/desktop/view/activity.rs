//! The Activity page: every request with its state as an icon, a progress
//! bar for its download and icon buttons for what can be done about it.

use super::*;

const SEARCH: &str = "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0 M15 15l6 6";
const CLOCK: &str = "M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18 M12 7v5l3 2";
const LOCK: &str = "M6 11h12v9H6z M8 11V8a4 4 0 0 1 8 0v3";
const DOWN: &str = "M12 4v11 M7 11l5 5 5-5 M5 20h14";
const UP: &str = "M12 20V9 M7 13l5-5 5 5 M5 4h14";
const FILING: &str = "M3 7h7l2 2h9v10H3z M12 12v4 M10 14l2 2 2-2";
const CHECK: &str = "M5 12l5 5 9-10";
const WARNING: &str = "M12 4l9 16H3z M12 10v4 M12 17v.5";
const STOPPED: &str = "M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18 M6 6l12 12";
const LIST: &str = "M4 6h16 M4 12h16 M4 18h10";
const AGAIN: &str = "M4 12a8 8 0 1 0 2.4-5.7 M4 4v4h4";
const CLOSE: &str = "M6 6l12 12 M18 6L6 18";
const WARN: u32 = 0xff6b7e;

/// What a request is doing, as an icon, its colour and the words for the tooltip.
fn state(status: &str) -> (&'static str, u32, &'static str) {
    match status {
        "requested" => (SEARCH, DIM, "Waiting to look for a release"),
        "searching" => (SEARCH, TEXT, "Looking for a release"),
        "release_selected" | "fetching_metadata" => (CLOCK, TEXT, "Starting the download"),
        "awaiting_vpn" => (LOCK, WARN, "Waiting for the VPN"),
        "downloading" => (DOWN, TEXT, "Downloading"),
        "verifying" => (FILING, TEXT, "Checking the files"),
        "importing" | "kodi_scanning" => (FILING, TEXT, "Adding to the library"),
        "seeding" => (UP, GOOD, "In the library, still sharing"),
        "available" => (CHECK, GOOD, "In the library"),
        "failed" => (WARNING, WARN, "Failed"),
        "cancelled" => (STOPPED, FAINT, "Cancelled"),
        _ => (CLOCK, DIM, "Working"),
    }
}

/// `1.4 GB`, for download sizes and speeds.
fn bytes(n: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n.max(0.);
    let mut unit = 0;
    while value >= 1000. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 || value >= 100. { format!("{value:.0} {}", UNITS[unit]) } else { format!("{value:.1} {}", UNITS[unit]) }
}

/// Speed and time left of a running download: `2.1 MB/s · 12 min`.
fn pace(download: &Value) -> String {
    let rate = download["downloadRate"].as_f64().unwrap_or_default();
    if rate <= 0. {
        return String::new();
    }
    let left = download["totalBytes"].as_f64().unwrap_or_default() - download["completedBytes"].as_f64().unwrap_or_default();
    let speed = format!("{}/s", bytes(rate));
    if left <= 0. {
        return speed;
    }
    let seconds = left / rate;
    let time = match seconds {
        s if s < 90. => "1 min".to_string(),
        s if s < 5400. => format!("{:.0} min", s / 60.),
        s if s < 172_800. => format!("{:.0} h", s / 3600.),
        s => format!("{:.0} d", s / 86_400.),
    };
    format!("{speed}   ·   {time}")
}

/// The small label that names an icon under the pointer.
struct Tip(gpui::SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // Tooltips are placed at the pointer; the margin keeps the label clear of it.
        div()
            .mt(unit(18.))
            .px(unit(9.))
            .py(unit(5.))
            .rounded(unit(8.))
            .border(unit(1.))
            .border_color(rgba(LINE))
            .bg(rgb(RAISED))
            .text_color(rgb(TEXT))
            .text_size(unit(12.))
            .child(self.0.clone())
    }
}

pub(super) fn tip(control: Stateful<Div>, words: impl Into<gpui::SharedString>) -> Stateful<Div> {
    let words = words.into();
    control.tooltip(move |_, cx| cx.new(|_| Tip(words.clone())).into())
}

impl Ui<'_, '_> {
    /// A square button that shows only an icon; the words appear on hover.
    pub(super) fn icon_button(&self, path: &str, words: &'static str, action: Action) -> Stateful<Div> {
        tip(
            self.click(action)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(unit(38.))
                .rounded(unit(12.))
                .bg(self.rgb(SURFACE))
                .border_color(self.rgba(LINE))
                .hover(|s| s.bg(self.rgb(RAISED)))
                .child(self.tinted(path, TEXT)),
            words,
        )
    }

    /// The bar, the percentage and the pace of one download.
    fn download_progress(&self, download: &Value, active: bool) -> Div {
        let done = progress(download) as f32;
        let pace = if active { pace(download) } else { String::new() };
        column()
            .flex_none()
            .w(unit(220.))
            .gap(unit(6.))
            .child(
                row()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .h(unit(6.))
                            .rounded(unit(3.))
                            .overflow_hidden()
                            .bg(self.rgba(0xffffff1a))
                            .child(
                                div()
                                    .h_full()
                                    .rounded(unit(3.))
                                    .bg(self.rgb(if active { ACCENT } else { FAINT }))
                                    .w(relative(done)),
                            ),
                    )
                    .child(
                        div()
                            .w(unit(38.))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .text_size(unit(13.))
                            .text_color(self.rgb(DIM))
                            .child(format!("{:.0}%", 100. * done)),
                    ),
            )
            .when(!pace.is_empty(), |c| c.child(self.label(pace).text_size(unit(11.))))
    }

    pub(super) fn activity(&self) -> Div {
        let mut body = column();
        let data = &self.page.data;
        let requests = list(&data["requests"]);
        for m in list(&data["monitors"]) {
            let path = format!("/api/media/v1/requests/monitors/{}", encode(text(m, "id")));
            let scope = match m["season"].as_u64() {
                Some(n) => format!("Season {n}"),
                None if m["media"]["type"] == "movie" => "Movie".to_string(),
                None => "New episodes".to_string(),
            };
            body = body.child(self.line()
                .child(self.tinted(CLOCK, GOOD))
                .child(column().flex_1().min_w_0()
                    .child(format!("{}   ·   {scope}   ·   {}", text(m, "title"), text(m, "qualityProfile")))
                    .child(self.label(text(m, "summary"))))
                .when(m["qualityProfile"] == "1080p", |row| {
                    let enabled = m["upgrades"] == true;
                    let update = post(format!("{path}/check?upgrades={}", !enabled), Value::Null);
                    if enabled {
                        row.child(self.button("Disable upgrades", update))
                    } else {
                        row.child(self.button("Upgrade to 1080p", confirm("Upgrade this monitor’s 720p and 1080i copies to 1080p? Both files will be kept.", update)))
                    }
                })
                .child(self.button("Check now", post(format!("{path}/check"), Value::Null)))
                .child(self.button("Stop monitoring", remove(path))));
        }
        if requests.is_empty() && list(&data["monitors"]).is_empty() {
            return body.child(self.label("No requests yet."));
        }
        for item in requests {
            let id = text(item, "id");
            let path = format!("/api/media/v1/requests/{}", encode(id));
            let status = text(item, "status");
            let scope = &item["scope"];
            let waiting = matches!(status, "requested" | "searching");
            // The job that finds and starts a release without anyone choosing.
            let finder = list(&data["jobs"]).iter().find(|job| {
                job["aggregateId"] == id
                    && job["type"] == "auto_select_release"
                    && matches!(text(job, "status"), "pending" | "running" | "waiting")
            });
            let (icon, color, mut words) = state(status);
            if waiting && finder.is_some() {
                words = "Finding the best release";
            }
            let mut subtitle = match text(scope, "kind") {
                "season" => format!("Season {}", scope["season"]),
                "episode" => format!("S{} E{}", scope["season"], scope["episode"]),
                _ => text(item, "qualityProfile").into(),
            };
            // Why it stopped or waits, where there is a reason to give.
            let reason = match status {
                "failed" => text(item, "error"),
                "requested" | "searching" => finder.map(|job| text(job, "lastError")).unwrap_or_default(),
                _ => "",
            };
            if !reason.is_empty() {
                subtitle = format!("{subtitle}   ·   {reason}");
            }
            let mut line = self
                .line()
                .child(tip(
                    self.quiet()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(unit(38.))
                        .rounded(unit(19.))
                        .bg(self.rgba(0xffffff0d))
                        .child(self.tinted(icon, color)),
                    words,
                ))
                .child(
                    column()
                        .flex_1()
                        .min_w(unit(130.))
                        .gap_1()
                        .child(div().truncate().child(text(item, "title").to_owned()))
                        .child(self.label(subtitle).truncate()),
                );
            if let Some(download) = list(&data["downloads"]).iter().find(|row| row["requestId"] == id)
                && !matches!(status, "available" | "seeding" | "cancelled" | "failed" | "requested" | "searching")
            {
                line = line.child(self.download_progress(download, status == "downloading"));
            }
            if waiting && scope["kind"] != "show" {
                if finder.is_none() {
                    line = line.child(self.icon_button(
                        DOWN,
                        "Download the best release",
                        post(format!("{path}/releases/best"), Value::Null),
                    ));
                }
                line = line.child(self.icon_button(
                    LIST,
                    "Choose a release yourself",
                    Action::Send("POST", format!("{path}/releases/search"), Value::Null, After::Releases(id.into())),
                ));
            }
            if status == "failed" {
                line = line.child(self.icon_button(AGAIN, "Try again", post(format!("{path}/retry"), Value::Null)));
            }
            if !matches!(status, "kodi_scanning" | "seeding" | "available" | "failed" | "cancelled") {
                line = line.child(self.icon_button(CLOSE, "Cancel", confirm("Cancel this request?", remove(path))));
            }
            body = body.child(line);
        }
        body
    }
}

#[test]
fn download_pace_reads_as_speed_and_time_left() {
    assert_eq!(bytes(999.), "999 B");
    assert_eq!(bytes(2.2 * 1024. * 1024.), "2.2 MB");
    assert_eq!(bytes(1000. * 1024. * 1024.), "1.0 GB");
    let download = json!({"downloadRate": 1024 * 1024, "totalBytes": 1024_i64 * 1024 * 1024, "completedBytes": 424 * 1024 * 1024});
    assert_eq!(pace(&download), "1.0 MB/s   ·   10 min");
    assert_eq!(pace(&json!({"downloadRate": 0, "totalBytes": 10})), "");
    assert_eq!(state("available").2, "In the library");
}
