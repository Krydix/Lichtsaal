//! Tests for the built-in player: a temporary library of empty files and a
//! fake video output. Nothing here leaves 127.0.0.1.

use std::sync::atomic::AtomicUsize;

use super::*;
use crate::config::Settings;
use crate::player::image_url;
use crate::testutil::{MockKodi, serve};
use crate::{Gateway, GatewayConfig, state};

const MATRIX: &str = "Movies/The Matrix (1999) {tmdb=603}/The Matrix (1999) [1080p BLU-RAY].mkv";
const SOME_FILM: &str = "Movies/Some Film (2020) {imdb=tt1234567}/Some Film (2020) [720p WEB-DL].mp4";
const SOUTH_PARK_3: &str = "TV Shows/South Park {tmdb=2190}/Season 14/South Park - S14E03 - Episode 03 [1080p BLU-RAY].mkv";
const SOUTH_PARK_4: &str = "TV Shows/South Park {tmdb=2190}/Season 14/South Park - S14E04 - Episode 04 [1080p BLU-RAY].mkv";
const SOUTH_PARK_15: &str = "TV Shows/South Park {tmdb=2190}/Season 15/South Park - S15E01 - Episode 01 [1080p BLU-RAY].mkv";

#[derive(Default)]
struct FakeOutput {
    finished: AtomicBool,
    tracks: Mutex<Vec<Value>>,
    selections: Mutex<Vec<OutputOption>>,
    calls: Mutex<Vec<String>>,
    state: Mutex<OutputState>,
}

impl FakeOutput {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().clone()
    }

    fn set(&self, active: bool, position: f64, duration: f64) {
        let mut state = self.state.lock();
        state.active = active;
        state.position = position;
        state.duration = duration;
    }
}

impl VideoOutput for FakeOutput {
    fn take_finished(&self) -> bool {
        self.finished.swap(false, Ordering::AcqRel)
    }
    fn options(&self) -> Value {
        json!({"tracks":*self.tracks.lock(),"speed":1})
    }
    fn set_option(&self, option: OutputOption) -> Result<()> {
        self.selections.lock().push(option);
        Ok(())
    }

    fn play(&self, source: &str, title: Option<&str>, start_seconds: f64) -> anyhow::Result<()> {
        self.calls.lock().push(format!("play {source} | {} | {start_seconds}", title.unwrap_or("-")));
        let mut state = self.state.lock();
        state.active = true;
        state.paused = false;
        state.position = start_seconds;
        Ok(())
    }

    fn stop(&self) -> anyhow::Result<()> {
        self.calls.lock().push("stop".into());
        self.state.lock().active = false;
        Ok(())
    }

    fn set_paused(&self, paused: bool) -> anyhow::Result<()> {
        self.calls.lock().push(format!("paused {paused}"));
        self.state.lock().paused = paused;
        Ok(())
    }

    fn seek_to(&self, seconds: f64) -> anyhow::Result<()> {
        self.calls.lock().push(format!("seek {seconds}"));
        self.state.lock().position = seconds;
        Ok(())
    }

    fn set_volume(&self, percent: f64) -> anyhow::Result<()> {
        self.calls.lock().push(format!("volume {percent}"));
        self.state.lock().volume = percent;
        Ok(())
    }

    fn state(&self) -> OutputState {
        self.state.lock().clone()
    }
}

#[derive(Default)]
struct FakeMetadata {
    lookups: AtomicUsize,
    seasons: AtomicUsize,
}

#[async_trait]
impl MetadataSource for FakeMetadata {
    async fn lookup(&self, kind: &str, tmdb_id: Option<&str>, _imdb_id: Option<&str>) -> Option<TitleMetadata> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        match (kind, tmdb_id) {
            ("movie", Some("603")) => Some(TitleMetadata {
                original_language: "en".into(),
                title: "The Matrix".into(),
                year: Some(1999),
                overview: "A hacker learns the truth.".into(),
                poster_url: "https://img.example/matrix-poster.jpg".into(),
                backdrop_url: "https://img.example/matrix-backdrop.jpg".into(),
                tmdb_id: Some("603".into()),
                imdb_id: Some("tt0133093".into()),
            }),
            ("tv", Some("2190")) => Some(TitleMetadata {
                original_language: "en".into(),
                title: "South Park".into(),
                year: Some(1997),
                overview: "Four boys.".into(),
                poster_url: "https://img.example/sp-poster.jpg".into(),
                backdrop_url: "https://img.example/sp-backdrop.jpg".into(),
                tmdb_id: Some("2190".into()),
                imdb_id: Some("tt0121955".into()),
            }),
            _ => None,
        }
    }

    async fn season(&self, tmdb_id: Option<&str>, _imdb_id: Option<&str>, season: i64) -> Vec<EpisodeMetadata> {
        self.seasons.fetch_add(1, Ordering::SeqCst);
        if tmdb_id != Some("2190") || season != 14 {
            return Vec::new();
        }
        vec![
            EpisodeMetadata {
                episode: 3,
                title: "Medicinal Fried Chicken".into(),
                overview: "KFC is banned.".into(),
                still_url: "https://img.example/sp-14-3.jpg".into(),
            },
            EpisodeMetadata { episode: 4, title: "You Have 0 Friends".into(), overview: String::new(), still_url: String::new() },
        ]
    }
}

struct Fixture {
    root: PathBuf,
    library: PathBuf,
    data: PathBuf,
    output: Arc<FakeOutput>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn empty() -> Self {
        let root = std::env::temp_dir().join(format!("gateway-local-{}", uuid::Uuid::new_v4().simple()));
        // Canonical, so absolute paths in assertions match on macOS (/private/var).
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let library = root.join("library");
        std::fs::create_dir_all(library.join("Movies")).unwrap();
        std::fs::create_dir_all(library.join("TV Shows")).unwrap();
        Self { data: root.join("data"), library, root, output: Arc::new(FakeOutput::default()) }
    }

    /// The three example paths, plus two more episodes.
    fn standard() -> Self {
        let fixture = Self::empty();
        for path in [MATRIX, SOME_FILM, SOUTH_PARK_3, SOUTH_PARK_4, SOUTH_PARK_15] {
            fixture.touch(path, 1_000);
        }
        fixture
    }

    fn touch(&self, relative: &str, size: u64) {
        let path = self.library.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    }

    fn abs(&self, relative: &str) -> String {
        self.library.join(relative).to_string_lossy().into_owned()
    }

    fn config(&self, output: bool, metadata: Option<Arc<dyn MetadataSource>>) -> LocalConfig {
        LocalConfig {
            library_dir: self.library.clone(),
            movies_folder: "Movies".into(),
            series_folder: "TV Shows".into(),
            output: output.then(|| self.output.clone() as Arc<dyn VideoOutput>),
            metadata,
        }
    }

    fn player(&self) -> LocalPlayer {
        LocalPlayer::new(reqwest::Client::new(), self.data.clone(), self.config(true, None))
    }

    fn player_with_metadata(&self, metadata: Arc<FakeMetadata>) -> LocalPlayer {
        LocalPlayer::new(reqwest::Client::new(), self.data.clone(), self.config(true, Some(metadata)))
    }

    fn watch_file(&self) -> Value {
        std::fs::read(self.data.join("library-watch.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null)
    }
}

async fn movie_id(player: &LocalPlayer, title: &str) -> i64 {
    let movies = player.library_movies().await.unwrap();
    movies.iter().find(|movie| movie["title"] == title).unwrap_or_else(|| panic!("no movie {title}"))["id"]
        .as_i64()
        .unwrap()
}

/// (show id, episodes) of the only show.
async fn show(player: &LocalPlayer) -> (i64, Vec<Value>) {
    let shows = player.library_tvshows().await.unwrap();
    let id = shows[0]["id"].as_i64().unwrap();
    (id, player.library_episodes(id).await.unwrap())
}

/// Pretend the current item started `seconds` ago.
fn age(player: &LocalPlayer, seconds: u64) {
    let mut current = player.inner.current.lock();
    let current = current.as_mut().expect("something is playing");
    let earlier = Instant::now().checked_sub(Duration::from_secs(seconds)).expect("clock");
    current.started = earlier;
    current.last_saved = earlier;
}

async fn eventually(mut check: impl AsyncFnMut() -> bool) {
    for _ in 0..300 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition was never met");
}

// --- parsing -------------------------------------------------------------------

#[test]
fn folder_and_file_names_are_parsed() {
    let parsed = parse_name("The Matrix (1999) {tmdb=603}");
    assert_eq!(
        parsed,
        ParsedName { title: "The Matrix".into(), year: Some(1999), tmdb: Some("603".into()), imdb: None, ..Default::default() }
    );
    let parsed = parse_name("Some Film (2020) {imdb=tt1234567}");
    assert_eq!((parsed.title.as_str(), parsed.year, parsed.imdb.as_deref()), ("Some Film", Some(2020), Some("tt1234567")));
    let parsed = parse_name("South Park {tmdb=2190}");
    assert_eq!((parsed.title.as_str(), parsed.year, parsed.tmdb.as_deref()), ("South Park", None, Some("2190")));
    assert_eq!(parse_name("The Matrix (1999) [1080p BLU-RAY]").title, "The Matrix");
    assert_eq!(parse_name("Blade Runner 2049 (2017)").title, "Blade Runner 2049");
    assert_eq!(parse_name("Untagged Thing").title, "Untagged Thing");
    assert_eq!(parse_name("(500) Days of Summer (2009)").title, "(500) Days of Summer");
    let release = parse_name("Loose.Movie.2011.1080p.BluRay.x264");
    assert_eq!((release.title.as_str(), release.year), ("Loose Movie", Some(2011)));
    assert_eq!(parse_name("No.Year.720p.WEB").title, "No Year");
    let numbered = parse_name("Blade.Runner.2049.2017.1080p.WEB");
    assert_eq!((numbered.title.as_str(), numbered.year), ("Blade Runner 2049", Some(2017)));
    assert_eq!(parse_name("Blade.Runner.2049.1080p.WEB").title, "Blade Runner 2049");
    // Other tag spellings, and things that only look like tags.
    assert_eq!(parse_name("Film [tmdbid-12]").tmdb.as_deref(), Some("12"));
    assert_eq!(parse_name("Film {imdb-tt42}").imdb.as_deref(), Some("tt42"));
    assert_eq!(parse_name("Film {tmdb=abc} {imdb=123}"), ParsedName { title: "Film".into(), ..Default::default() });
}

#[test]
fn episode_numbers_are_found_anywhere_in_the_name() {
    let parse = |stem: &str, season: Option<i64>| parse_episode(stem, season);
    assert_eq!(
        parse("South Park - S14E03 - Episode 03 [1080p BLU-RAY]", Some(14)),
        Some((14, 3, 3, "Episode 03".into()))
    );
    assert_eq!(parse("show.s02e11.1080p.web.h264-grp", None), Some((2, 11, 11, String::new())));
    assert_eq!(parse("Show S01 E02", None), Some((1, 2, 2, String::new())));
    assert_eq!(parse("Show - 3x07 - Title", None), Some((3, 7, 7, "Title".into())));
    assert_eq!(parse("Show 1920x1080 clip", None), None);
    assert_eq!(parse("05 - The One", Some(2)), Some((2, 5, 5, "The One".into())));
    assert_eq!(parse("Episode 12", Some(0)), Some((0, 12, 12, String::new())));
    assert_eq!(parse("Behind the scenes", Some(1)), None);
    assert_eq!(parse("05 - The One", None), None);
    assert_eq!(parse("Show.S01E02E03E04.1080p", None), Some((1, 2, 4, String::new())));
    assert_eq!(parse("Show - S01E02-E03 - Episodes 02-03 [1080p]", None), Some((1, 2, 3, "Episodes 02-03".into())));
    assert_eq!(parse("Show S01E02-03", None), Some((1, 2, 3, String::new())));
    assert_eq!(parse("Show - S01E02 - 24 Hours", None), Some((1, 2, 2, "24 Hours".into())));
    assert_eq!(parse("Show.S01E02-720p", None), Some((1, 2, 2, "720p".into())));

    assert_eq!(season_from_folder("Season 14"), Some(14));
    assert_eq!(season_from_folder("season_02"), Some(2));
    assert_eq!(season_from_folder("S03"), Some(3));
    assert_eq!(season_from_folder("Specials"), Some(0));
    assert_eq!(season_from_folder("Soundtrack"), None);

    assert!(is_sample("sample") && is_sample("the.film-sample") && is_sample("Film-trailer"));
    assert!(!is_sample("Trailer Park Boys") && !is_sample("Sample People (2000)"));
}

#[test]
fn id_collisions_resolve_deterministically() {
    let keys = ["b".to_string(), "c".to_string(), "a".to_string()];
    let ids = assign_ids(&keys, |_| 5);
    assert_eq!((ids["a"], ids["b"], ids["c"]), (5, 6, 7));
    let mut reversed = keys.to_vec();
    reversed.reverse();
    assert_eq!(assign_ids(&reversed, |_| 5), ids);
    // Wraps below 2^48 and never hands out 0.
    let ids = assign_ids(&keys, |_| ID_MASK);
    assert_eq!((ids["a"], ids["b"]), (ID_MASK, 1));
    let id = hash_id("movie:Movies/The Matrix (1999) {tmdb=603}");
    assert!(id > 0 && id < (1 << 48));
    assert_eq!(id, hash_id("movie:Movies/The Matrix (1999) {tmdb=603}"));
}

// --- scanning --------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn scans_the_documented_layout_and_tolerates_odd_ones() {
    let fixture = Fixture::standard();
    fixture.touch("Movies/Old Film (1950)/old.avi", 10);
    fixture.touch("Movies/Loose.Movie.2011.1080p.BluRay.mkv", 10);
    // Several files: the largest is the film; samples never are.
    fixture.touch("Movies/Big Film (2001) {tmdb=7}/extra.mkv", 10);
    fixture.touch("Movies/Big Film (2001) {tmdb=7}/Big Film (2001).mkv", 5_000);
    fixture.touch("Movies/Big Film (2001) {tmdb=7}/big.film-sample.mkv", 9_000);
    fixture.touch("Movies/Big Film (2001) {tmdb=7}/Sample/clip.mkv", 9_000);
    // The id tag only on the file.
    fixture.touch("Movies/File Tagged (2015)/File Tagged (2015) {tmdb=88} [1080p].mkv", 10);
    // Ignored: staging folders, empty folders, non-video files.
    fixture.touch("Movies/.lichtsaal-import-staging/Hidden (2020)/hidden.mkv", 10);
    fixture.touch("Movies/Notes (2020)/readme.txt", 10);
    fixture.touch("TV Shows/.lichtsaal-import-staging/Show/Season 1/Show - S01E01.mkv", 10);
    fixture.touch("TV Shows/loose.s01e01.mkv", 10);
    // Tolerant episode layouts.
    fixture.touch("TV Shows/Odd Show (2019)/Specials/Odd Show - S00E01 - Pilot Special.mkv", 10);
    fixture.touch("TV Shows/Odd Show (2019)/Season 2/05 - The One.mp4", 10);
    fixture.touch("TV Shows/Odd Show (2019)/odd.show.s03e02.720p.web.ts", 10);
    fixture.touch("TV Shows/Odd Show (2019)/Season 2/Odd Show - S02E06 - small.mkv", 10);
    fixture.touch("TV Shows/Odd Show (2019)/Season 2/Odd Show - S02E06 - large.mkv", 20);
    // Symlinks are only followed inside the library.
    let outside = fixture.root.join("outside/Secret (2022)");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::File::create(outside.join("secret.mkv")).unwrap();
    std::os::unix::fs::symlink(&outside, fixture.library.join("Movies/Secret (2022)")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.mkv"), fixture.library.join("Movies/Linked.File.2022.mkv")).unwrap();
    std::os::unix::fs::symlink(
        fixture.library.join("Movies/Old Film (1950)/old.avi"),
        fixture.library.join("Movies/Inside Link (1950).avi"),
    )
    .unwrap();

    let player = fixture.player();
    let movies = player.library_movies().await.unwrap();
    let titles: Vec<&str> = movies.iter().map(|movie| movie["title"].as_str().unwrap()).collect();
    assert_eq!(
        titles,
        ["Big Film", "File Tagged", "Inside Link", "Loose Movie", "The Matrix", "Old Film", "Some Film"]
    );
    let by_title = |title: &str| movies.iter().find(|movie| movie["title"] == title).unwrap();
    let index = player.inner.library().await.unwrap();
    let file = |name| index.movie(by_title(name)["id"].as_i64().unwrap()).unwrap().file.clone();
    assert_eq!(file("The Matrix"), fixture.library.join(MATRIX));
    assert_eq!(by_title("The Matrix")["uniqueid"], json!({ "tmdb": "603" }));
    assert_eq!(by_title("Some Film")["uniqueid"], json!({ "imdb": "tt1234567" }));
    assert_eq!(by_title("Some Film")["year"], json!(2020));
    assert_eq!(file("Big Film"), fixture.library.join("Movies/Big Film (2001) {tmdb=7}/Big Film (2001).mkv"));
    assert_eq!(by_title("File Tagged")["uniqueid"], json!({ "tmdb": "88" }));
    assert_eq!(by_title("Old Film")["uniqueid"], json!({}));
    assert_eq!(by_title("Loose Movie")["year"], json!(2011));

    let shows = player.library_tvshows().await.unwrap();
    let titles: Vec<&str> = shows.iter().map(|show| show["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Odd Show", "South Park"]);
    let odd = player.library_episodes(shows[0]["id"].as_i64().unwrap()).await.unwrap();
    let numbers: Vec<(i64, i64, &str)> = odd
        .iter()
        .map(|episode| {
            (episode["season"].as_i64().unwrap(), episode["episode"].as_i64().unwrap(), episode["title"].as_str().unwrap())
        })
        .collect();
    assert_eq!(numbers, [(0, 1, "Pilot Special"), (2, 5, "The One"), (2, 6, "large"), (3, 2, "Episode 2")]);
    let south_park = player.library_episodes(shows[1]["id"].as_i64().unwrap()).await.unwrap();
    assert_eq!(south_park.len(), 3);
    assert_eq!(index.episode(south_park[0]["id"].as_i64().unwrap()).unwrap().1.file, fixture.library.join(SOUTH_PARK_3));
}

#[tokio::test]
async fn ids_are_stable_safe_integers_and_the_scan_is_cached() {
    let fixture = Fixture::standard();
    let first = fixture.player();
    let second = fixture.player();
    let ids = async |player: &LocalPlayer| {
        let mut ids: Vec<i64> =
            player.library_movies().await.unwrap().iter().map(|movie| movie["id"].as_i64().unwrap()).collect();
        let (show_id, episodes) = show(player).await;
        ids.push(show_id);
        ids.extend(episodes.iter().map(|episode| episode["id"].as_i64().unwrap()));
        ids
    };
    let first_ids = ids(&first).await;
    assert_eq!(first_ids, ids(&second).await);
    assert_eq!(first_ids.len(), 6);
    assert!(first_ids.iter().all(|id| *id > 0 && *id < (1 << 53)));
    assert_eq!(first_ids.iter().collect::<HashSet<_>>().len(), 6);

    // A new file shows up after scan_library(), not before (cached scan).
    fixture.touch("Movies/New Film (2024)/new.mkv", 10);
    assert_eq!(first.library_movies().await.unwrap().len(), 2);
    first.scan_library().await.unwrap();
    assert_eq!(first.library_movies().await.unwrap().len(), 3);
    // The other ids did not move.
    assert_eq!(movie_id(&first, "The Matrix").await, movie_id(&second, "The Matrix").await);
}

#[tokio::test]
async fn a_missing_library_folder_is_an_empty_library() {
    let fixture = Fixture::empty();
    std::fs::remove_dir_all(&fixture.library).unwrap();
    let player = fixture.player();
    assert!(player.library_movies().await.unwrap().is_empty());
    assert!(player.library_tvshows().await.unwrap().is_empty());
    assert!(player.ping().await.is_ok());
}

// --- item shapes -----------------------------------------------------------------

#[tokio::test]
async fn items_without_metadata_have_the_kodi_shape() {
    let fixture = Fixture::standard();
    let player = fixture.player();
    let id = movie_id(&player, "The Matrix").await;
    let movie = player.movie_details(id).await.unwrap();
    assert!(movie["addedAt"].as_u64().unwrap() > 0);
    assert_eq!(
        movie,
        json!({
            "addedAt":movie["addedAt"], "lastPlayed":0,
            "movieid": id, "label": "The Matrix", "title": "The Matrix", "year": 1999, "genre": [], "plot": "",
            "runtime": 0, "playcount": 0, "resume": { "position": 0, "total": 0 }, "art": {},
            "offline": false, "uniqueid": { "tmdb": "603" },
            "id": id, "type": "movies", "poster": "", "fanart": "", "watched": false, "progress": 0
        })
    );

    let (show_id, episodes) = show(&player).await;
    let details = player.tvshow_details(show_id).await.unwrap();
    assert_eq!(details["episodes"], json!(episodes));
    let mut without_episodes = details.clone();
    without_episodes.as_object_mut().unwrap().remove("episodes");
    assert!(episodes.contains(&details["recentEpisode"]));
    assert!(details["addedAt"].as_u64().unwrap() > 0);
    assert_eq!(
        without_episodes,
        json!({
            "addedAt":details["addedAt"], "recentEpisode":details["recentEpisode"], "lastPlayed":null, "nextEpisode":null,
            "tvshowid": show_id, "label": "South Park", "title": "South Park", "year": 0, "genre": [], "plot": "",
            "playcount": 0, "art": {}, "season": 2, "episode": 3, "watchedepisodes": 0,
            "offline": false, "uniqueid": { "tmdb": "2190" },
            "id": show_id, "type": "tvshows", "poster": "", "fanart": "", "watched": false, "progress": 0
        })
    );
    assert_eq!(player.library_tvshows().await.unwrap(), [without_episodes]);

    let episode_id = episodes[0]["id"].as_i64().unwrap();
    player.set_watched(LibraryKind::Episodes, episode_id, true).await.unwrap();
    let updated = player.library_tvshows().await.unwrap();
    assert_eq!(updated[0]["nextEpisode"], episodes[1]);
    assert!(updated[0]["lastPlayed"].as_u64().unwrap() > 0);
    assert_eq!(
        episodes[0],
        json!({
            "episodeid": episode_id, "label": "Episode 03", "title": "Episode 03", "plot": "", "runtime": 0,
            "playcount": 0, "resume": { "position": 0, "total": 0 }, "art": {}, "thumbnail": "",
            "season": 14, "episode": 3, "showtitle": "South Park", "tvshowid": show_id,
            "offline": false,
            "id": episode_id, "type": "episodes", "poster": "", "fanart": "", "watched": false, "progress": 0
        })
    );
    assert!(player.movie_details(12345).await.is_err());
    assert!(player.tvshow_details(12345).await.is_err());
}

#[tokio::test]
async fn metadata_is_fetched_in_the_background_cached_and_retried() {
    let fixture = Fixture::standard();
    let source = Arc::new(FakeMetadata::default());
    let player = fixture.player_with_metadata(source.clone());

    // The first listing never waits for the source.
    let movies = player.library_movies().await.unwrap();
    assert_eq!(movies[0]["poster"], json!(""));
    eventually(async || player.library_movies().await.unwrap()[0]["poster"] != "").await;
    let movies = player.library_movies().await.unwrap();
    let matrix = &movies[0];
    assert_eq!(matrix["title"], json!("The Matrix"));
    assert_eq!(matrix["plot"], json!("A hacker learns the truth."));
    assert_eq!(matrix["poster"], json!(image_url("https://img.example/matrix-poster.jpg")));
    assert_eq!(matrix["fanart"], json!(image_url("https://img.example/matrix-backdrop.jpg")));
    assert_eq!(matrix["art"]["poster"], json!("https://img.example/matrix-poster.jpg"));
    assert_eq!(matrix["uniqueid"], json!({ "tmdb": "603", "imdb": "tt0133093" }));
    // "Some Film" is unknown to the source: listed anyway, asked once.
    assert_eq!(movies[1]["title"], json!("Some Film"));
    eventually(async || source.lookups.load(Ordering::SeqCst) == 2).await;
    for _ in 0..3 {
        player.library_movies().await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(source.lookups.load(Ordering::SeqCst), 2);

    // Shows, and episode titles per season once a show is opened.
    let (show_id, _) = show(&player).await;
    eventually(async || {
        let details = player.tvshow_details(show_id).await.unwrap();
        details["poster"] != "" && details["episodes"][0]["title"] == "Medicinal Fried Chicken"
    })
    .await;
    let details = player.tvshow_details(show_id).await.unwrap();
    assert_eq!(details["plot"], json!("Four boys."));
    assert_eq!(details["year"], json!(1997));
    let episode = &details["episodes"][0];
    assert_eq!(episode["plot"], json!("KFC is banned."));
    assert_eq!(episode["poster"], json!(image_url("https://img.example/sp-14-3.jpg")));
    assert_eq!(episode["art"]["tvshow.poster"], json!("https://img.example/sp-poster.jpg"));
    assert_eq!(details["episodes"][1]["title"], json!("You Have 0 Friends"));
    // Season 15 is unknown to the source: the file name's title stays.
    assert_eq!(details["episodes"][2]["title"], json!("Episode 01"));

    // Persisted: a new player without any source shows the same.
    eventually(async || {
        let file: Value = load_json::<Value>(&fixture.data.join("library-metadata.json"));
        file["titles"]["movie:tmdb:603"]["data"]["title"] == "The Matrix"
            && file["titles"]["movie:imdb:tt1234567"]["data"].is_null()
            && file["titles"]["movie:imdb:tt1234567"]["fetched_at"].is_u64()
            && file["seasons"]["tv:tmdb:2190:s14"]["episodes"][0]["episode"] == 3
    })
    .await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(fixture.data.join("library-metadata.json")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let offline = fixture.player();
    assert_eq!(offline.library_movies().await.unwrap()[0]["poster"], matrix["poster"]);

    // A failed lookup is retried once it is ten minutes old.
    let lookups = source.lookups.load(Ordering::SeqCst);
    player.inner.metadata.lock().file.titles.get_mut("movie:imdb:tt1234567").unwrap().fetched_at -= 601;
    player.library_movies().await.unwrap();
    eventually(async || source.lookups.load(Ordering::SeqCst) == lookups + 1).await;
}

#[tokio::test]
async fn the_metadata_source_can_be_set_later() {
    let fixture = Fixture::standard();
    let player = fixture.player();
    assert_eq!(player.library_movies().await.unwrap()[0]["poster"], json!(""));
    player.set_metadata_source(Arc::new(FakeMetadata::default()));
    eventually(async || player.library_movies().await.unwrap()[0]["poster"] != "").await;
}

// --- playback --------------------------------------------------------------------

#[tokio::test]
async fn plays_movies_with_and_without_resume() {
    let fixture = Fixture::standard();
    let player = fixture.player();
    let id = movie_id(&player, "The Matrix").await;

    player.play_library_item(LibraryKind::Movies, id, true).await.unwrap();
    assert_eq!(fixture.output.calls(), [format!("play {} | The Matrix | 0", fixture.abs(MATRIX))]);
    // The gateway polls right after a play command, then about once a second.
    player.playback_state().await.unwrap();
    fixture.output.set(true, 1_200.0, 8_000.0);
    let state = player.playback_state().await.unwrap();
    let active = state.active.unwrap();
    assert_eq!((active.position, active.duration, active.paused), (1_200.0, 8_000.0, false));
    assert_eq!(
        active.library_item,
        Some(LibraryNowPlaying {
            series_id: None,
            id: json!(id),
            media_type: "movie".into(),
            title: "The Matrix".into(),
            subtitle: "Library".into(),
            thumbnail: String::new(),
            poster: String::new(),
        })
    );
    // Within ten seconds of the last write nothing is written...
    assert_eq!(fixture.watch_file(), Value::Null);
    // ...but pausing writes at once.
    player.play_pause().await.unwrap();
    assert_eq!(fixture.output.calls().last().unwrap(), "paused true");
    assert!(player.playback_state().await.unwrap().active.unwrap().paused);
    let key = "Movies/The Matrix (1999) {tmdb=603}";
    assert_eq!(fixture.watch_file()["items"][key]["position"], json!(1_200.0));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(fixture.data.join("library-watch.json")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // And so does the ten-second interval.
    player.play_pause().await.unwrap();
    player.playback_state().await.unwrap();
    fixture.output.set(true, 1_300.0, 8_000.0);
    player.playback_state().await.unwrap();
    assert_eq!(fixture.watch_file()["items"][key]["position"], json!(1_200.0));
    age(&player, 11);
    player.playback_state().await.unwrap();
    assert_eq!(fixture.watch_file()["items"][key]["position"], json!(1_300.0));

    player.seek(1_500.0).await.unwrap();
    player.set_volume(130.0).await.unwrap();
    assert_eq!(player.playback_state().await.unwrap().volume, Some(100.0));
    player.stop().await.unwrap();
    assert_eq!(&fixture.output.calls()[3..], ["seek 1500", "volume 100", "stop"]);
    assert_eq!(player.playback_state().await.unwrap().active, None);

    // The item shows the progress; resume starts there, play does not.
    let movie = player.movie_details(id).await.unwrap();
    assert_eq!(movie["resume"], json!({ "position": 1500, "total": 8000 }));
    assert_eq!(movie["runtime"], json!(8000));
    assert_eq!(movie["progress"], json!(0.1875));
    assert_eq!((&movie["playcount"], &movie["watched"]), (&json!(0), &json!(false)));
    player.play_library_item(LibraryKind::Movies, id, true).await.unwrap();
    assert_eq!(fixture.output.calls().last().unwrap(), &format!("play {} | The Matrix | 1500", fixture.abs(MATRIX)));
    player.play_library_item(LibraryKind::Movies, id, false).await.unwrap();
    assert_eq!(fixture.output.calls().last().unwrap(), &format!("play {} | The Matrix | 0", fixture.abs(MATRIX)));

    assert!(player.play_library_item(LibraryKind::Movies, 1, false).await.is_err());
    assert!(player.play_library_item(LibraryKind::TvShows, id, false).await.is_err());
    // Remote keys mean nothing to the built-in player.
    player.input(InputAction::Select).await.unwrap();
    player.send_text("hello").await.unwrap();
}

#[tokio::test]
async fn a_stale_output_state_is_not_recorded_for_the_next_item() {
    let fixture = Fixture::standard();
    let player = fixture.player();
    let matrix = movie_id(&player, "The Matrix").await;
    let other = movie_id(&player, "Some Film").await;
    player.play_library_item(LibraryKind::Movies, matrix, false).await.unwrap();
    player.playback_state().await.unwrap();
    fixture.output.set(true, 7_000.0, 8_000.0);
    player.playback_state().await.unwrap();

    player.play_library_item(LibraryKind::Movies, other, false).await.unwrap();
    // The output still reports the old film for a moment.
    fixture.output.set(true, 7_500.0, 8_000.0);
    let state = player.playback_state().await.unwrap();
    assert_eq!(state.active.unwrap().library_item.unwrap().id, json!(other));
    // Loading: briefly inactive, which is not "finished".
    fixture.output.set(false, 0.0, 0.0);
    assert_eq!(player.playback_state().await.unwrap().active, None);
    fixture.output.set(true, 2.0, 5_000.0);
    let state = player.playback_state().await.unwrap();
    assert_eq!(state.active.unwrap().library_item.unwrap().title, "Some Film");
    let other_item = player.movie_details(other).await.unwrap();
    assert_eq!((&other_item["watched"], &other_item["resume"]["position"]), (&json!(false), &json!(0)));
    // The first film kept its own position.
    assert_eq!(player.movie_details(matrix).await.unwrap()["resume"]["position"], json!(7000));
}

#[tokio::test]
async fn episodes_play_with_a_full_title_and_skip_to_their_neighbours() {
    let fixture = Fixture::standard();
    let source = Arc::new(FakeMetadata::default());
    let player = fixture.player_with_metadata(source);
    let (show_id, episodes) = show(&player).await;
    eventually(async || {
        let details = player.tvshow_details(show_id).await.unwrap();
        details["poster"] != "" && details["episodes"][0]["title"] == "Medicinal Fried Chicken"
    })
    .await;
    let ids: Vec<i64> = episodes.iter().map(|episode| episode["id"].as_i64().unwrap()).collect();

    player.play_library_item(LibraryKind::Episodes, ids[0], false).await.unwrap();
    assert_eq!(
        fixture.output.calls(),
        [format!("play {} | South Park · S14 E3 · Medicinal Fried Chicken | 0", fixture.abs(SOUTH_PARK_3))]
    );
    player.playback_state().await.unwrap();
    fixture.output.set(true, 30.0, 1_300.0);
    let item = player.playback_state().await.unwrap().active.unwrap().library_item.unwrap();
    assert_eq!(
        item,
        LibraryNowPlaying {
            series_id: Some(show_id),
            id: json!(ids[0]),
            media_type: "episode".into(),
            title: "Medicinal Fried Chicken".into(),
            subtitle: "South Park · S14 E3".into(),
            thumbnail: "https://img.example/sp-backdrop.jpg".into(),
            poster: "https://img.example/sp-poster.jpg".into(),
        }
    );

    // Previous at the first episode: nothing happens.
    player.skip(SkipDirection::Previous).await.unwrap();
    assert_eq!(fixture.output.calls().len(), 1);
    player.skip(SkipDirection::Next).await.unwrap();
    assert_eq!(
        fixture.output.calls().last().unwrap(),
        &format!("play {} | South Park · S14 E4 · You Have 0 Friends | 0", fixture.abs(SOUTH_PARK_4))
    );
    // Across the season boundary, then no further.
    player.skip(SkipDirection::Next).await.unwrap();
    assert_eq!(
        fixture.output.calls().last().unwrap(),
        &format!("play {} | South Park · S15 E1 · Episode 01 | 0", fixture.abs(SOUTH_PARK_15))
    );
    player.skip(SkipDirection::Next).await.unwrap();
    assert_eq!(fixture.output.calls().len(), 3);
    player.skip(SkipDirection::Previous).await.unwrap();
    assert!(fixture.output.calls().last().unwrap().contains("S14 E4"));
    // The first episode kept the position it was left at.
    assert_eq!(player.library_episodes(show_id).await.unwrap()[0]["resume"]["position"], json!(30));

    // A movie or a URL has no neighbours.
    player.play_url("https://cdn.example/video.mp4").await.unwrap();
    assert_eq!(fixture.output.calls().last().unwrap(), "play https://cdn.example/video.mp4 | - | 0");
    let calls = fixture.output.calls().len();
    player.skip(SkipDirection::Next).await.unwrap();
    assert_eq!(fixture.output.calls().len(), calls);
    fixture.output.set(true, 40.0, 100.0);
    assert_eq!(player.playback_state().await.unwrap().active.unwrap().library_item, None);
}

#[tokio::test]
async fn watch_state_survives_a_restart_and_marks_watched_near_the_end() {
    let fixture = Fixture::standard();
    let player = fixture.player();
    let matrix = movie_id(&player, "The Matrix").await;
    let (show_id, episodes) = show(&player).await;
    let ids: Vec<i64> = episodes.iter().map(|episode| episode["id"].as_i64().unwrap()).collect();

    // Stopped half-way: a resume point.
    player.play_library_item(LibraryKind::Movies, matrix, false).await.unwrap();
    player.playback_state().await.unwrap();
    fixture.output.set(true, 4_000.0, 8_000.0);
    player.playback_state().await.unwrap();
    player.stop().await.unwrap();

    // 90 % seen: watched, and nothing to resume.
    player.play_library_item(LibraryKind::Episodes, ids[0], false).await.unwrap();
    fixture.output.set(true, 5.0, 1_000.0);
    player.playback_state().await.unwrap();
    fixture.output.set(true, 899.0, 1_000.0);
    player.playback_state().await.unwrap();
    assert_eq!(player.library_episodes(show_id).await.unwrap()[0]["watched"], json!(false));
    fixture.output.set(true, 900.0, 1_000.0);
    player.playback_state().await.unwrap();
    let episode = &player.library_episodes(show_id).await.unwrap()[0];
    assert_eq!((&episode["watched"], &episode["playcount"]), (&json!(true), &json!(1)));
    assert_eq!(episode["resume"], json!({ "position": 0, "total": 1000 }));
    player.stop().await.unwrap();

    // The output ends on its own within 30 s of the end: watched.
    player.play_library_item(LibraryKind::Episodes, ids[1], false).await.unwrap();
    fixture.output.set(true, 5.0, 200.0);
    player.playback_state().await.unwrap();
    fixture.output.set(true, 175.0, 200.0);
    player.playback_state().await.unwrap();
    assert_eq!(player.library_episodes(show_id).await.unwrap()[1]["watched"], json!(false));
    age(&player, 900);
    fixture.output.set(false, 0.0, 0.0);
    assert_eq!(player.playback_state().await.unwrap().active, None);
    assert!(player.inner.current.lock().is_none());

    // Closed early on its own: a resume point, not watched.
    player.play_library_item(LibraryKind::Episodes, ids[2], false).await.unwrap();
    fixture.output.set(true, 3.0, 1_000.0);
    player.playback_state().await.unwrap();
    fixture.output.set(true, 500.0, 1_000.0);
    player.playback_state().await.unwrap();
    age(&player, 900);
    fixture.output.set(false, 0.0, 0.0);
    player.playback_state().await.unwrap();

    let restarted = fixture.player();
    let movie = restarted.movie_details(matrix).await.unwrap();
    assert_eq!(movie["resume"], json!({ "position": 4000, "total": 8000 }));
    assert_eq!(movie["progress"], json!(0.5));
    let details = restarted.tvshow_details(show_id).await.unwrap();
    assert_eq!((&details["watchedepisodes"], &details["playcount"]), (&json!(2), &json!(0)));
    let watched: Vec<&Value> = details["episodes"].as_array().unwrap().iter().map(|episode| &episode["watched"]).collect();
    assert_eq!(watched, [&json!(true), &json!(true), &json!(false)]);
    assert_eq!(details["episodes"][2]["resume"]["position"], json!(500));
    let file = fixture.watch_file();
    let entry = &file["items"]["TV Shows/South Park {tmdb=2190}#S14E03"];
    assert_eq!((&entry["watched"], &entry["position"], &entry["duration"]), (&json!(true), &json!(0.0), &json!(1000.0)));
    assert!(entry["updated_at"].as_u64().unwrap() > 1_600_000_000);

    // Explicit marks.
    restarted.set_watched(LibraryKind::Movies, matrix, true).await.unwrap();
    let movie = restarted.movie_details(matrix).await.unwrap();
    assert_eq!((&movie["watched"], &movie["progress"]), (&json!(true), &json!(0)));
    restarted.set_watched(LibraryKind::Episodes, ids[0], false).await.unwrap();
    restarted.set_watched(LibraryKind::Episodes, ids[2], true).await.unwrap();
    let again = fixture.player();
    assert_eq!(again.movie_details(matrix).await.unwrap()["playcount"], json!(1));
    let details = again.tvshow_details(show_id).await.unwrap();
    let watched: Vec<&Value> = details["episodes"].as_array().unwrap().iter().map(|episode| &episode["watched"]).collect();
    assert_eq!(watched, [&json!(false), &json!(true), &json!(true)]);
    again.set_watched(LibraryKind::TvShows, show_id, true).await.unwrap();
    let details = again.tvshow_details(show_id).await.unwrap();
    assert_eq!((&details["watched"], &details["watchedepisodes"]), (&json!(true), &json!(3)));
    assert!(again.set_watched(LibraryKind::Movies, 1, true).await.is_err());
}

#[tokio::test]
async fn short_clips_are_not_marked_watched() {
    let fixture = Fixture::standard();
    let player = fixture.player();
    let id = movie_id(&player, "Some Film").await;
    player.play_library_item(LibraryKind::Movies, id, false).await.unwrap();
    fixture.output.set(true, 59.0, 60.0);
    player.playback_state().await.unwrap();
    player.stop().await.unwrap();
    assert_eq!(player.movie_details(id).await.unwrap()["watched"], json!(false));
}

#[tokio::test]
async fn headless_serves_the_library_but_cannot_play() {
    let fixture = Fixture::standard();
    let player = LocalPlayer::new(reqwest::Client::new(), fixture.data.clone(), fixture.config(false, None));
    assert!(!player.screen_attached());
    assert!(player.ping().await.is_ok());
    let id = movie_id(&player, "The Matrix").await;
    assert_eq!(player.playback_state().await.unwrap(), PlaybackState::default());
    let expected = "Open the Lichtsaal app on this computer to play.";
    let message = |result: Result<()>| result.unwrap_err().to_string();
    assert_eq!(message(player.play_library_item(LibraryKind::Movies, id, false).await), expected);
    assert_eq!(message(player.play_url("https://cdn.example/v.mp4").await), expected);
    assert_eq!(message(player.play_pause().await), expected);
    assert_eq!(message(player.seek(1.0).await), expected);
    assert_eq!(message(player.stop().await), expected);
    assert_eq!(message(player.skip(SkipDirection::Next).await), expected);
    assert_eq!(message(player.set_volume(10.0).await), expected);
    player.set_watched(LibraryKind::Movies, id, true).await.unwrap();
    assert_eq!(player.movie_details(id).await.unwrap()["watched"], json!(true));
}

// --- artwork ---------------------------------------------------------------------

#[tokio::test]
async fn artwork_must_be_an_https_image_of_sane_size() {
    let fixture = Fixture::empty();
    let player = fixture.player();
    for source in [
        "http://img.example/poster.jpg",
        "file:///etc/passwd",
        "image://poster/",
        "/etc/passwd",
        "",
    ] {
        let error = player.fetch_image(source).await.unwrap_err().to_string();
        assert_eq!(error, "Artwork not found.", "{source}");
    }

    // The download itself, against a loopback server (plain HTTP).
    let base = serve(
        axum::Router::new()
            .route("/poster.png", axum::routing::get(|| async { ([("content-type", "image/png")], "PNGDATA") }))
            .route("/page", axum::routing::get(|| async { ([("content-type", "text/html")], "<script>") }))
            .route(
                "/huge.png",
                axum::routing::get(|| async { ([("content-type", "image/png")], vec![0u8; IMAGE_MAX_BYTES + 1]) }),
            ),
    )
    .await;
    let http = reqwest::Client::new();
    let get = |path: &str| download_image(&http, Url::parse(&format!("{base}{path}")).unwrap());
    let image = get("/poster.png").await.unwrap();
    assert_eq!((image.content_type.as_str(), &image.bytes[..]), ("image/png", &b"PNGDATA"[..]));
    assert_eq!(get("/page").await.unwrap_err().to_string(), "Artwork is not an image.");
    assert_eq!(get("/huge.png").await.unwrap_err().to_string(), "Artwork is too large.");
    assert_eq!(get("/missing").await.unwrap_err().to_string(), "Artwork returned HTTP 404.");
}

// --- availability and catalog enrichment -----------------------------------------

fn task(source: &str, media_type: &str, id: &str, scope: Value, paths: &[&str]) -> Value {
    json!({ "media": { "source": source, "type": media_type, "id": id }, "scope": scope, "relativePaths": paths })
}

#[tokio::test]
async fn availability_matches_by_id_path_and_title() {
    let fixture = Fixture::standard();
    fixture.touch("TV Shows/Imdb Show (2010) {imdb=tt7654321}/Season 1/Imdb Show - S01E01.mkv", 10);
    fixture.touch("TV Shows/Imdb Show (2010) {imdb=tt7654321}/Season 1/Imdb Show - S01E02.mkv", 10);
    let player = fixture.player();
    let matrix = movie_id(&player, "The Matrix").await;
    let some_film = movie_id(&player, "Some Film").await;
    let shows = player.library_tvshows().await.unwrap();
    let imdb_show = player.library_episodes(shows[0]["id"].as_i64().unwrap()).await.unwrap();
    let south_park = player.library_episodes(shows[1]["id"].as_i64().unwrap()).await.unwrap();
    let check = async |task: Value| player.availability(&task).await.unwrap().to_json();
    let found = |kind: &str, id: &Value| json!({ "available": true, "itemType": kind, "itemId": id });
    let missing = json!({ "available": false, "itemType": "", "itemId": 0 });
    let movie = json!({ "kind": "movie" });

    // Movies: tmdb id, imdb id, file path, title + year.
    assert_eq!(check(task("tmdb", "movie", "603", movie.clone(), &[])).await, found("movie", &json!(matrix)));
    assert_eq!(check(task("imdb", "movie", "tt1234567", movie.clone(), &[])).await, found("movie", &json!(some_film)));
    assert_eq!(check(task("tmdb", "movie", "604", movie.clone(), &[])).await, missing);
    assert_eq!(check(task("imdb", "movie", "tt603", movie.clone(), &[])).await, missing);
    assert_eq!(check(task("tmdb", "movie", "unknown", movie.clone(), &[MATRIX])).await, found("movie", &json!(matrix)));
    assert_eq!(check(task("tmdb", "movie", "unknown", movie.clone(), &["Movies/Nope (2000)/nope.mkv"])).await, missing);
    let mut titled = task("tmdb", "movie", "999", movie.clone(), &[]);
    titled["title"] = json!("Some Film");
    assert_eq!(check(titled.clone()).await, missing);
    titled["year"] = json!(2020);
    assert_eq!(check(titled).await, found("movie", &json!(some_film)));

    // Episode scope.
    let episode = |season: i64, episode: i64| json!({ "kind": "episode", "season": season, "episode": episode });
    assert_eq!(
        check(task("tmdb", "tv", "2190", episode(14, 3), &[SOUTH_PARK_3])).await,
        found("episode", &south_park[0]["id"])
    );
    assert_eq!(check(task("tmdb", "tv", "2190", episode(14, 4), &[])).await, found("episode", &south_park[1]["id"]));
    assert_eq!(check(task("tmdb", "tv", "2190", episode(14, 5), &[])).await, missing);
    assert_eq!(check(task("tmdb", "tv", "2190", episode(14, 3), &[SOUTH_PARK_4])).await, missing);
    assert_eq!(check(task("imdb", "tv", "tt7654321", episode(1, 2), &[])).await, found("episode", &imdb_show[1]["id"]));
    assert_eq!(check(task("imdb", "tv", "tt7654321", episode(2, 1), &[])).await, missing);
    // Another show's S14E03 does not count for an unknown show...
    assert_eq!(check(task("tmdb", "tv", "1", episode(14, 3), &[])).await, missing);
    assert_eq!(check(task("imdb", "tv", "tt2190", episode(14, 3), &[])).await, missing);
    // ...unless the imported file itself is visible.
    assert_eq!(
        check(task("tmdb", "tv", "unknown", episode(14, 3), &[SOUTH_PARK_3])).await,
        found("episode", &south_park[0]["id"])
    );

    // Season scope: an episode of the season, and every imported path.
    let season = |number: i64| json!({ "kind": "season", "season": number });
    assert_eq!(
        check(task("tmdb", "tv", "2190", season(14), &[SOUTH_PARK_3, SOUTH_PARK_4])).await,
        found("episode", &south_park[0]["id"])
    );
    assert_eq!(check(task("tmdb", "tv", "2190", season(15), &[])).await, found("episode", &south_park[2]["id"]));
    assert_eq!(check(task("tmdb", "tv", "2190", season(14), &[SOUTH_PARK_3, SOUTH_PARK_15])).await, missing);
    assert_eq!(check(task("tmdb", "tv", "2190", season(16), &[])).await, missing);
    assert_eq!(check(task("imdb", "tv", "tt7654321", season(1), &[])).await, found("episode", &imdb_show[0]["id"]));

    for invalid in [
        task("tvdb", "movie", "603", movie.clone(), &[]),
        task("tmdb", "book", "603", movie.clone(), &[]),
        task("tmdb", "movie", "", movie.clone(), &[]),
        task("tmdb", "movie", "603", json!({}), &[]),
    ] {
        assert_eq!(player.availability(&invalid).await.unwrap_err().to_string(), "Invalid availability task.");
    }
}

#[tokio::test]
async fn catalog_payloads_gain_in_library_flags() {
    let fixture = Fixture::standard();
    fixture.touch("Movies/Amélie (2001)/amelie.mkv", 10);
    let player = fixture.player();
    let media = |source: &str, kind: &str, id: &str| json!({ "source": source, "type": kind, "id": id });

    // Result lists.
    let mut results = json!({ "items": [
        { "media": media("tmdb", "movie", "603"), "title": "Matrix", "year": 1999 },
        { "media": media("imdb", "movie", "tt1234567"), "title": "x" },
        { "media": media("tmdb", "movie", "194"), "title": "AMELIE", "year": 2001 },
        { "media": media("tmdb", "movie", "5"), "title": "Unknown", "year": 2001 },
        { "media": media("tmdb", "tv", "2190"), "title": "South Park", "year": 1997 },
        { "media": media("imdb", "tv", "tt1"), "title": "South Park", "year": 1997 },
        { "media": media("tvdb", "movie", "603"), "title": "The Matrix", "year": 1999 },
        "not an item"
    ] });
    player.enrich_catalog(&mut results).await.unwrap();
    let flags: Vec<Value> = results["items"].as_array().unwrap().iter().map(|item| item["inLibrary"].clone()).collect();
    assert_eq!(
        flags,
        [json!(true), json!(true), json!(true), json!(false), json!(true), json!(false), Value::Null, Value::Null]
    );
    let mut empty = json!({ "items": [] });
    player.enrich_catalog(&mut empty).await.unwrap();
    assert_eq!(empty, json!({ "items": [] }));

    // A single title.
    let mut single = json!({ "media": media("tmdb", "movie", "603"), "title": "The Matrix" });
    player.enrich_catalog(&mut single).await.unwrap();
    assert_eq!(single["inLibrary"], json!(true));

    // Show details: complete seasons only.
    let mut details = json!({
        "media": media("tmdb", "tv", "2190"), "title": "South Park",
        "seasons": [
            { "number": 14, "episodeCount": 2 }, { "number": 15, "episodeCount": 14 },
            { "number": 16, "episodeCount": 0 }, { "number": 15, "episodeCount": 1 }
        ]
    });
    player.enrich_catalog(&mut details).await.unwrap();
    assert_eq!(details["inLibrary"], json!(true));
    let flags: Vec<&Value> = details["seasons"].as_array().unwrap().iter().map(|season| &season["inLibrary"]).collect();
    assert_eq!(flags, [&json!(true), &json!(false), &json!(false), &json!(true)]);
    let mut absent = json!({ "media": media("imdb", "tv", "tt9"), "title": "Nope", "seasons": [{ "number": 1, "episodeCount": 1 }] });
    player.enrich_catalog(&mut absent).await.unwrap();
    assert_eq!(absent["inLibrary"], json!(false));
    assert!(absent["seasons"][0].get("inLibrary").is_none());

    // One season: per-episode flags.
    let mut season = json!({
        "media": media("tmdb", "tv", "2190"), "number": 14,
        "episodes": [{ "number": 3 }, { "number": 4 }, { "number": 5 }]
    });
    player.enrich_catalog(&mut season).await.unwrap();
    let flags: Vec<&Value> = season["episodes"].as_array().unwrap().iter().map(|episode| &episode["inLibrary"]).collect();
    assert_eq!(flags, [&json!(true), &json!(true), &json!(false)]);
    let mut other = json!({ "media": media("tmdb", "tv", "1"), "number": 14, "episodes": [{ "number": 3 }] });
    player.enrich_catalog(&mut other).await.unwrap();
    assert!(other["episodes"][0].get("inLibrary").is_none());
}

#[test]
fn kodi_matchers_also_compare_imdb_ids() {
    let item = json!({ "uniqueid": { "tmdb": "603", "imdb": "tt0133093" } });
    assert!(unique_id_matches_source(&item, "tmdb", &json!(603)));
    assert!(unique_id_matches_source(&item, "imdb", &json!("tt0133093")));
    assert!(!unique_id_matches_source(&item, "imdb", &json!("603")));
    assert!(!unique_id_matches_source(&item, "tvdb", &json!("603")));
    assert!(!unique_id_matches_source(&json!({ "uniqueid": { "imdb": null } }), "imdb", &Value::Null));
    let catalog = json!({ "media": { "source": "imdb", "type": "movie", "id": "tt0133093" }, "title": "zzz" });
    assert!(kodi_catalog_item_matches(&item, &catalog));
}

// --- the gateway with a built-in player ---------------------------------------------

struct Server {
    gateway: Gateway,
    router: axum::Router,
}

impl Server {
    async fn start(data_dir: &Path, local: Option<LocalConfig>) -> Self {
        Self::with_binary(data_dir, local, "/nonexistent/yt-dlp".into()).await
    }

    async fn with_binary(data_dir: &Path, local: Option<LocalConfig>, yt_dlp_bin: String) -> Self {
        Self::with_tools(data_dir, local, yt_dlp_bin, "/nonexistent/ffmpeg".into()).await
    }

    async fn with_tools(data_dir: &Path, local: Option<LocalConfig>, yt_dlp_bin: String, ffmpeg_bin: String) -> Self {
        let config = GatewayConfig {
            data_dir: data_dir.to_path_buf(),
            yt_sync_base_url: "http://127.0.0.1:1".into(),
            public_base_url: "http://127.0.0.1:0".into(),
            local,
        };
        let settings = Settings {
            yt_dlp_bin,
            ffmpeg_bin,
            resolve_timeout: Duration::from_secs(2),
            kodi_timeout: Duration::from_secs(2),
            sponsorblock_api_url: "http://127.0.0.1:1".into(),
            media_base_url: "http://127.0.0.1:1".into(),
            browser_debug_port: 1,
            browser_profile_dir: data_dir.join("profile"),
            browser_executable: Some("/nonexistent/chrome".into()),
            poll_interval: Duration::from_secs(3600),
        };
        let gateway = Gateway::with_settings(config, settings).await.unwrap();
        Self { router: gateway.router(), gateway }
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Value) -> (u16, Value) {
        use tower::ServiceExt;
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.send(reqwest::Method::GET, path, Value::Null).await
    }
}

fn write_state(data_dir: &Path, kodi_address: &str) {
    std::fs::create_dir_all(data_dir).unwrap();
    let state = json!({ "kodi": { "address": kodi_address, "username": "", "password": "" } });
    std::fs::write(state::state_file(data_dir), state.to_string()).unwrap();
}

fn saved_state(data_dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(state::state_file(data_dir)).unwrap()).unwrap()
}

async fn mock_kodi() -> MockKodi {
    MockKodi::start(|method, _| match method {
        "JSONRPC.Ping" => json!("pong"),
        "Player.GetActivePlayers" => json!([]),
        "Application.GetProperties" => json!({ "volume": 33 }),
        "VideoLibrary.GetMovies" => json!({ "movies": [{ "movieid": 4, "title": "Kodi Film" }] }),
        _ => json!("OK"),
    })
    .await
}

#[tokio::test]
async fn the_built_in_player_is_the_default_and_the_choice_is_saved() {
    let fixture = Fixture::standard();
    let kodi = mock_kodi().await;
    write_state(&fixture.data, &kodi.address());
    let server = Server::start(&fixture.data, Some(fixture.config(true, None))).await;
    let builtin = json!({ "player": "builtin", "builtinAvailable": true, "kodiConfigured": true, "screenAttached": true });
    let chose_kodi = json!({ "player": "kodi", "builtinAvailable": true, "kodiConfigured": true, "screenAttached": true });

    assert_eq!(server.get("/api/player").await, (200, builtin.clone()));
    // Nothing was chosen yet, so nothing is written.
    assert!(saved_state(&fixture.data).get("player").is_none());
    let (_, status) = server.get("/api/status").await;
    assert_eq!((&status["player"], &status["kodiConnected"]), (&json!("builtin"), &json!(true)));

    // The library, playback and now-playing come from the folder.
    let (code, library) = server.get("/api/kodi/library/movies").await;
    assert_eq!(code, 200);
    assert_eq!(library["items"][0]["title"], json!("The Matrix"));
    let id = library["items"][0]["id"].clone();
    assert!(server.get(&format!("/api/kodi/library/movies/{id}")).await.1.get("file").is_none());
    let (code, _) =
        server.send(reqwest::Method::POST, "/api/kodi/play", json!({ "type": "movies", "id": id, "resume": false })).await;
    assert_eq!(code, 200);
    assert_eq!(fixture.output.calls(), [format!("play {} | The Matrix | 0", fixture.abs(MATRIX))]);
    server.gateway.core.poll().await;
    fixture.output.set(true, 12.0, 8_000.0);
    server.gateway.core.poll().await;
    let (_, state) = server.get("/api/queue").await;
    assert_eq!(
        state["nowPlaying"],
        json!({
            "id": id, "identity": format!("movie:{id}"), "source": "kodi", "mediaType": "movie",
            "title": "The Matrix", "channelName": "Library", "thumbnail": "", "poster": "", "libraryId": id
        })
    );
    assert_eq!(state["playback"]["currentTime"], json!(12));
    assert!(!kodi.methods().iter().any(|method| method != "JSONRPC.Ping"), "{:?}", kodi.methods());
    assert_eq!(
        server.get("/api/kodi/image?url=http%3A%2F%2F127.0.0.1%2Fx.png").await,
        (400, json!({ "error": "Artwork not found." }))
    );

    // Bad choices.
    let put = async |body: Value| server.send(reqwest::Method::PUT, "/api/player", body).await;
    for body in [json!({ "player": "vlc" }), json!({}), json!({ "player": 1 })] {
        assert_eq!(put(body).await, (400, json!({ "error": "Choose the \"builtin\" or the \"kodi\" player." })));
    }
    assert_eq!(server.get("/api/player").await.1, builtin);

    // Switching to Kodi stops the built-in video and is persisted.
    assert_eq!(put(json!({ "player": "kodi" })).await, (200, chose_kodi.clone()));
    assert_eq!(fixture.output.calls().last().unwrap(), "stop");
    assert_eq!(saved_state(&fixture.data)["player"], json!("kodi"));
    assert_eq!(server.get("/api/queue").await.1["nowPlaying"], Value::Null);
    let (_, library) = server.get("/api/kodi/library/movies").await;
    assert_eq!(library["items"][0]["title"], json!("Kodi Film"));
    let (_, status) = server.get("/api/status").await;
    assert_eq!((&status["player"], &status["kodiConnected"]), (&json!("kodi"), &json!(true)));
    // The built-in film kept its resume point.
    assert_eq!(fixture.watch_file()["items"]["Movies/The Matrix (1999) {tmdb=603}"]["position"], json!(12.0));

    // A restart keeps the choice; switching back works too.
    drop(server);
    let server = Server::start(&fixture.data, Some(fixture.config(true, None))).await;
    assert_eq!(server.get("/api/player").await, (200, chose_kodi));
    let put = async |body: Value| server.send(reqwest::Method::PUT, "/api/player", body).await;
    assert_eq!(put(json!({ "player": "builtin" })).await, (200, builtin));
    assert_eq!(saved_state(&fixture.data)["player"], json!("builtin"));
    assert_eq!(server.get("/api/kodi/library/movies").await.1["items"][0]["title"], json!("The Matrix"));
}

#[tokio::test]
async fn kodi_can_only_be_chosen_once_it_is_configured() {
    let fixture = Fixture::standard();
    std::fs::create_dir_all(&fixture.data).unwrap();
    // Kodi was picked by accident and never set up.
    std::fs::write(state::state_file(&fixture.data), json!({ "player": "kodi" }).to_string()).unwrap();
    let server = Server::start(&fixture.data, Some(fixture.config(true, None))).await;
    let builtin = json!({ "player": "builtin", "builtinAvailable": true, "kodiConfigured": false, "screenAttached": true });
    assert_eq!(server.get("/api/player").await, (200, builtin.clone()));
    assert_eq!(saved_state(&fixture.data)["player"], json!("builtin"));

    let put = async |path: &str, body: Value| server.send(reqwest::Method::PUT, path, body).await;
    assert_eq!(
        put("/api/player", json!({ "player": "kodi" })).await,
        (400, json!({ "error": "Configure Kodi before choosing it as the player." }))
    );
    assert_eq!(server.get("/api/player").await.1, builtin);

    // Saving the settings, even the default address, makes Kodi a choice.
    let kodi = mock_kodi().await;
    assert_eq!(put("/api/settings/kodi", json!({ "address": kodi.address() })).await.0, 200);
    assert_eq!(server.get("/api/player").await.1["kodiConfigured"], json!(true));
    assert_eq!(put("/api/player", json!({ "player": "kodi" })).await.0, 200);
    drop(server);
    let server = Server::start(&fixture.data, Some(fixture.config(true, None))).await;
    assert_eq!(server.get("/api/player").await.1["player"], json!("kodi"));
}

#[tokio::test]
async fn the_player_is_ready_without_kodi_and_headless_reports_no_screen() {
    let fixture = Fixture::standard();
    // Nothing listens on this Kodi address.
    write_state(&fixture.data, "http://127.0.0.1:1/jsonrpc");
    let server = Server::start(&fixture.data, Some(fixture.config(false, None))).await;
    assert_eq!(
        server.get("/api/player").await.1,
        json!({ "player": "builtin", "builtinAvailable": true, "kodiConfigured": true, "screenAttached": false })
    );
    assert_eq!(server.get("/api/status").await.1["kodiConnected"], json!(true));
    let id = server.get("/api/kodi/library/movies").await.1["items"][0]["id"].clone();
    assert_eq!(
        server.send(reqwest::Method::POST, "/api/kodi/play", json!({ "type": "movies", "id": id })).await,
        (400, json!({ "error": "Open the Lichtsaal app on this computer to play." }))
    );
    // set_metadata_source reaches the built-in player.
    server.gateway.set_metadata_source(Arc::new(FakeMetadata::default()));
    eventually(async || server.get("/api/kodi/library/movies").await.1["items"][0]["poster"] != "").await;

    let (code, _) = server.send(reqwest::Method::PUT, "/api/player", json!({ "player": "kodi" })).await;
    assert_eq!(code, 200);
    assert_eq!(server.get("/api/status").await.1["kodiConnected"], json!(false));
}

#[tokio::test]
async fn without_a_local_config_the_gateway_only_knows_kodi() {
    let fixture = Fixture::standard();
    let kodi = mock_kodi().await;
    write_state(&fixture.data, &kodi.address());
    let server = Server::start(&fixture.data, None).await;
    let only_kodi = json!({ "player": "kodi", "builtinAvailable": false, "kodiConfigured": true, "screenAttached": false });
    assert_eq!(server.get("/api/player").await, (200, only_kodi.clone()));
    assert_eq!(server.get("/api/status").await.1["player"], json!("kodi"));
    assert_eq!(server.get("/api/kodi/library/movies").await.1["items"][0]["title"], json!("Kodi Film"));
    assert!(saved_state(&fixture.data).get("player").is_none());
    assert!(!fixture.data.join("library-watch.json").exists());

    assert_eq!(
        server.send(reqwest::Method::PUT, "/api/player", json!({ "player": "builtin" })).await,
        (400, json!({ "error": "The built-in player is not available on this server." }))
    );
    assert!(saved_state(&fixture.data).get("player").is_none());
    assert_eq!(server.send(reqwest::Method::PUT, "/api/player", json!({ "player": "kodi" })).await, (200, only_kodi));
    assert_eq!(saved_state(&fixture.data)["player"], json!("kodi"));
    // A no-op without a built-in player.
    server.gateway.set_metadata_source(Arc::new(FakeMetadata::default()));

    // A saved "builtin" cannot be honoured without one either.
    drop(server);
    let mut saved = saved_state(&fixture.data);
    saved["player"] = json!("builtin");
    std::fs::write(state::state_file(&fixture.data), saved.to_string()).unwrap();
    let server = Server::start(&fixture.data, None).await;
    assert_eq!(server.get("/api/player").await.1["player"], json!("kodi"));
    assert_eq!(saved_state(&fixture.data)["player"], json!("builtin"));
}

#[cfg(unix)]
async fn delayed_playback(
    fixture: &Fixture,
) -> (Gateway, tokio::task::JoinHandle<Result<axum::response::Response, std::convert::Infallible>>) {
    use axum::{body::Body, http::Request};
    use std::os::unix::fs::PermissionsExt;
    use tower::ServiceExt;
    let script = fixture.data.join("stub");
    std::fs::create_dir_all(&fixture.data).unwrap();
    std::fs::write(&script, "#!/bin/sh\nsleep 0.4\necho https://example.invalid/video\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = GatewayConfig {
        data_dir: fixture.data.clone(),
        yt_sync_base_url: "invalid:".into(),
        public_base_url: "http://127.0.0.1:8095".into(),
        local: Some(fixture.config(true, None)),
    };
    let mut settings = Settings::from_env(&config);
    settings.yt_dlp_bin = script.to_string_lossy().to_string();
    settings.sponsorblock_api_url = "invalid:".into();
    let g = Gateway::with_settings(config, settings).await.unwrap();
    let send = |path: &str, payload: Value| {
        g.router().oneshot(Request::builder().method("POST").uri(path).body(Body::from(payload.to_string())).unwrap())
    };
    let yt = tokio::spawn(send("/api/playback/play", json!({"id":"abcdefghijk","title":"Delayed video"})));
    tokio::time::timeout(Duration::from_secs(2), async {
        while g.core.snapshot()["playback"]["buffering"] != true {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(g.core.snapshot()["playback"]["buffering"], true);
    assert_eq!(g.loading_title().borrow().as_deref(), Some("Delayed video"));
    assert!(fixture.output.calls().is_empty());
    (g, yt)
}

#[cfg(unix)]
#[tokio::test]
async fn projector_follows_latest_selection_before_streams_resolve() {
    let fixture = Fixture::standard();
    let (g, first) = delayed_playback(&fixture).await;
    let mut title = g.loading_title();
    let core = g.core.clone();
    let second = tokio::spawn(async move {
        core.play_video(json!({"id":"mnopqrstuvw","title":"  Second film  "})).await
    });
    tokio::time::timeout(Duration::from_secs(2), title.changed()).await.unwrap().unwrap();
    assert_eq!(title.borrow().as_deref(), Some("Second film"));
    assert!(fixture.output.calls().is_empty());
    assert_eq!(first.await.unwrap().unwrap().status(), 200);
    second.await.unwrap().unwrap();
    // The screen can briefly have neither a picture nor mpv metadata after loadfile.
    g.core.poll().await;
    assert_eq!(title.borrow().as_deref(), Some("Second film"));
    fixture.output.set(true, 0.1, 0.);
    g.core.poll().await;
    assert!(title.borrow().is_none());
}

#[tokio::test]
async fn failed_lookup_clears_the_projector_title() {
    let fixture = Fixture::empty();
    let server = Server::start(&fixture.data, Some(fixture.config(true, None))).await;
    let title = server.gateway.loading_title();
    let play = json!({"id":"abcdefghijk","title":"Missing film"});
    let (code, _) = server.send(reqwest::Method::POST, "/api/playback/play", play).await;
    assert_eq!(code, 400);
    assert!(title.has_changed().unwrap());
    assert!(title.borrow().is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn library_supersedes_pending_youtube() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let fixture = Fixture::standard();
    let (g, yt) = delayed_playback(&fixture).await;
    let movie_id = g.player().library_movies().await.unwrap()[0]["id"].clone();
    let payload = json!({"type":"movies","id":movie_id});
    let movie = g.router().oneshot(Request::post("/api/kodi/play").body(Body::from(payload.to_string())).unwrap()).await.unwrap();
    assert_eq!(movie.status(), 200);
    let older = yt.await.unwrap().unwrap();
    assert_eq!(older.status(), 200);
    assert!(g.loading_title().borrow().is_none());
    assert_eq!(fixture.output.calls().len(), 1, "The latest play intent must win");
}

#[cfg(unix)]
#[tokio::test]
async fn stop_cancels_pending_youtube() {
    let fixture = Fixture::standard();
    let (g, yt) = delayed_playback(&fixture).await;
    g.core.stop().await.unwrap();
    assert_eq!(yt.await.unwrap().unwrap().status(), 200);
    assert_eq!(fixture.output.calls(), ["stop"]);
    assert!(g.loading_title().borrow().is_none());
    assert_eq!(g.core.snapshot()["nowPlaying"], Value::Null);
    assert_eq!(g.core.snapshot()["playback"]["buffering"], false);
}

#[cfg(unix)]
#[tokio::test]
async fn switching_output_cancels_pending_youtube() {
    let fixture = Fixture::standard();
    let (g, yt) = delayed_playback(&fixture).await;
    g.core.runtime.lock().app.kodi_configured = true;
    g.core.choose_player(crate::state::PlayerChoice::Kodi).await.unwrap();
    assert_eq!(yt.await.unwrap().unwrap().status(), 200);
    assert!(!fixture.output.calls().iter().any(|call| call.starts_with("play ")));
    assert_eq!(g.core.snapshot()["playerInfo"]["player"], "kodi");
    assert!(g.loading_title().borrow().is_none());
}

#[tokio::test]
async fn series_choices_are_durable_but_guest_changes_are_transient() {
    let fixture = Fixture::standard();
    let server = Server::start(&fixture.data, Some(fixture.config(true, None))).await;
    let core = &server.gateway.core;
    let local = core.switch.as_ref().unwrap().local();
    let (_, episodes) = show(local).await;
    let first = episodes[0]["id"].as_i64().unwrap();
    let second = episodes[1]["id"].as_i64().unwrap();
    let tracks = |id: i64| {
        vec![
            json!({"kind":"audio","id":1,"language":"eng","selected":true}),
            json!({"kind":"audio","id":id,"language":"ger"}),
        ]
    };
    *fixture.output.tracks.lock() = tracks(2);
    core.play_library(LibraryKind::Episodes, first, false).await.unwrap();
    core.poll().await;
    let identity = format!("episode:{first}");
    let update = |id| json!({"kind":"audio","id":id,"identity":identity});
    assert_eq!(server.send(reqwest::Method::PUT, "/api/settings/series-option", update(2)).await.0, 200);
    assert_eq!(server.send(reqwest::Method::PUT, "/api/player/options", update(1)).await.0, 200);
    assert!(saved_state(&fixture.data)["seriesTracks"].to_string().contains("de"));
    *fixture.output.tracks.lock() = tracks(7);
    core.play_library(LibraryKind::Episodes, second, false).await.unwrap();
    core.poll().await;
    core.poll().await;
    assert_eq!(
        fixture.output.selections.lock().as_slice(),
        [OutputOption::Audio { id: 2 }, OutputOption::Audio { id: 1 }, OutputOption::Audio { id: 7 }]
    );
    assert_eq!(server.send(reqwest::Method::PUT, "/api/settings/series-option", update(2)).await.0, 400);
}

#[tokio::test]
async fn library_cues_still_and_handoff_follow_one_playback() {
    let fixture = Fixture::standard();
    let meta = fixture.root.join("segments.ffmeta");
    std::fs::write(&meta, ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=3000\nEND=20000\ntitle=Intro\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=100000\nEND=120000\ntitle=Credits\n").unwrap();
    let Ok(result) = std::process::Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=s=160x90:r=2:d=120", "-i"])
        .arg(&meta).args(["-map_chapters","1","-c:v","mpeg4"]).arg(fixture.abs(SOUTH_PARK_3)).status()
    else { return };
    assert!(result.success());
    std::fs::copy(fixture.abs(SOUTH_PARK_3), fixture.abs(SOUTH_PARK_4)).unwrap();
    let server = Server::with_tools(&fixture.data, Some(fixture.config(true, None)), "/nonexistent/yt-dlp".into(), "ffmpeg".into()).await;
    let gateway = &server.gateway;
    let core = &gateway.core;
    let local = gateway.local_player().unwrap();
    let (_, episodes) = show(&local).await;
    let first = episodes[0]["id"].as_i64().unwrap();
    let last = episodes[2]["id"].as_i64().unwrap();
    let (_, peer) = local.analysis_files(true, first).await.unwrap();
    assert_eq!(peer.unwrap(), fixture.library.join(SOUTH_PARK_4));
    assert!(local.analysis_files(true, last).await.unwrap().1.is_none());
    let cues = gateway.segments();
    core.play_library(LibraryKind::Episodes, first, false).await.unwrap();
    fixture.output.set(true, 5., 120.);
    core.poll().await;
    eventually(async || cues.borrow().intro.is_some()).await;
    let token = cues.borrow().token;
    assert_eq!(core.snapshot()["playback"]["intro"], json!({"start":3.0,"end":20.0,"token":token}));
    // The poster over the credits knows the next episode long before the end.
    let following = gateway.following();
    eventually(async || following.borrow().is_some()).await;
    assert_eq!(following.borrow().as_ref().map(|n| (n.token, n.id, n.seconds)), Some((token, episodes[1]["id"].as_i64().unwrap(), 0)));
    assert!(gateway.next_still(token).await.unwrap().starts_with(&[0xff, 0xd8]));
    gateway.play_following(token + 1).await.unwrap();
    assert_eq!(cues.borrow().token, token);
    assert_eq!(core.snapshot()["playback"]["previewToken"], token);
    assert_eq!(core.snapshot()["playback"]["credits"][0][0], 100.);
    let before = fixture.output.calls();
    assert!(core.preview(token, 121).await.is_none());
    assert!(core.preview(token + 1, 15).await.is_none());
    let frame = core.preview(token, 15).await.unwrap();
    assert!(frame.starts_with(&[0xff, 0xd8]));
    assert_eq!(core.preview(token, 15).await.unwrap(), frame);
    assert_ne!(core.preview(token, 65).await.unwrap(), frame);
    assert_eq!(fixture.output.calls(), before);
    assert_eq!(fixture.output.state().position, 5.);
    gateway.respond_to_cue(token, Some(20.)).await.unwrap();
    assert_eq!(fixture.output.state().position, 20.);
    age(&local,60);
    fixture.output.set(true, 103., 120.);
    core.poll().await;
    assert_eq!(core.snapshot()["playback"]["creditsToken"],token);
    assert!(gateway.upcoming().borrow().is_none());
    gateway.respond_to_cue(token,None).await.unwrap();
    assert!(!cues.borrow().in_credits(103.));
    assert_eq!(fixture.output.state().position,103.);
    fixture.output.finished.store(true, Ordering::Release);
    fixture.output.set(false,0.,0.);
    core.poll().await;
    assert!(cues.borrow().intro.is_none());
    assert!(gateway.next_still(token).await.unwrap().starts_with(&[0xff,0xd8]));
    gateway.answer_next(token,true).await.unwrap();
    assert!(gateway.next_still(token).await.is_none());
    assert!(following.borrow().is_none());
    assert!(core.preview(token, 15).await.is_none());
    gateway.respond_to_cue(token,Some(20.)).await.unwrap();
    assert_eq!(fixture.output.state().position,0.);
    core.stop().await.unwrap();
    assert_eq!(cues.borrow().token,0);
}

#[tokio::test]
async fn live_credits_follow_the_playhead_and_only_advance_once_on_eof() {
    let fixture = Fixture::standard();
    let server = Server::start(&fixture.data, Some(fixture.config(true, None))).await;
    let gateway = &server.gateway;
    let core = &gateway.core;
    let local = gateway.local_player().unwrap();
    let (_, episodes) = show(&local).await;
    let first = episodes[0]["id"].as_i64().unwrap();
    let next = gateway.upcoming();
    let tick = async |time| {
        fixture.output.set(true, time, 120.);
        core.poll().await;
    };
    for cancel in [true, false] {
        core.play_library(LibraryKind::Episodes, first, false).await.unwrap();
        tick(1.).await;
        age(&local, 60);
        // No decoder required for this test. Simulate a mid-credit scene
        // followed by a final roll with a contiguous successor.
        core.runtime.lock().segments.send_modify(|cues| cues.credits = vec![(80., 92.), (97., 121.)]);
        tick(85.).await;
        assert!(next.borrow().is_none());
        assert_eq!(core.snapshot()["playback"]["creditNext"]["id"], episodes[1]["id"]);
        tick(110.2).await;
        let token = next.borrow().as_ref().unwrap().token;
        assert_eq!(core.snapshot()["playback"]["nextEpisode"]["duringCredits"], true);
        let before = fixture.output.calls();
        tick(114.1).await;
        fixture.output.state.lock().paused = true;
        core.poll().await;
        assert_eq!(next.borrow().as_ref().unwrap().seconds, 6);
        fixture.output.state.lock().paused = false;
        tick(95.).await;
        assert!(next.borrow().is_none());
        assert!(core.snapshot()["playback"]["creditNext"].is_null());
        gateway.answer_next(token, true).await.unwrap();
        assert_eq!(fixture.output.calls(), before);
        tick(110.5).await;
        if cancel {
            let following = gateway.following();
            eventually(async || following.borrow().is_some()).await;
            gateway.answer_next(token, false).await.unwrap();
            // The poster leaves with the offer.
            assert!(following.borrow().is_none());
        }
        tick(119.95).await;
        assert_eq!(next.borrow().is_none(), cancel);
        assert_eq!(fixture.output.calls(), before);
        fixture.output.finished.store(true, Ordering::Release);
        fixture.output.set(false, 0., 0.);
        core.poll().await;
        assert!(next.borrow().is_none());
        assert_eq!(fixture.output.calls().len(), before.len() + usize::from(!cancel));
        if !cancel {
            assert!(fixture.output.calls().last().unwrap().contains("S14E04"));
            gateway.answer_next(token, true).await.unwrap();
            assert_eq!(fixture.output.calls().len(), before.len() + 1);
        }
    }
    core.play_library(LibraryKind::Episodes, first, false).await.unwrap();
    tick(1.).await;
    age(&local,60);
    core.runtime.lock().segments.send_modify(|c| c.credits = vec![(80.,121.)]);
    tick(81.).await;
    let token = core.snapshot()["playback"]["creditNext"]["token"].as_u64().unwrap();
    let before = fixture.output.calls().len();
    for _ in 0..2 {
        core.control(&json!({"action":"playNextEpisode","token":token})).await.unwrap();
    }
    assert_eq!(fixture.output.calls().len(), before + 1);
    assert!(fixture.output.calls().last().unwrap().contains("S14E04"));
    assert!(core.snapshot()["playback"]["creditNext"].is_null());

}

#[tokio::test]
async fn only_natural_episode_end_offers_a_single_shared_countdown() {
    let fixture = Fixture::standard();
    let server = Server::start(&fixture.data, Some(fixture.config(true, None))).await;
    let core = &server.gateway.core;
    let local = core.switch.as_ref().unwrap().local();
    let (_, episodes) = show(local).await;
    let first = episodes[0]["id"].as_i64().unwrap();
    let next = server.gateway.upcoming();
    let finish = async |natural: bool| {
        core.play_library(LibraryKind::Episodes, first, false).await.unwrap();
        core.poll().await;
        age(local, 60);
        fixture.output.set(true, 1199., 1200.);
        core.poll().await;
        fixture.output.finished.store(natural, Ordering::Release);
        fixture.output.set(false, 0., 0.);
        core.poll().await;
    };
    finish(false).await;
    assert!(next.borrow().is_none());
    finish(true).await;
    let token = next.borrow().as_ref().unwrap().token;
    assert_eq!(core.snapshot()["playback"]["nextEpisode"]["id"], episodes[1]["id"]);
    let respond = async |action: &str, token: u64| {
        let reply =
            server.send(reqwest::Method::POST, "/api/playback/control", json!({"action":action,"token":token})).await;
        assert_eq!(reply.0, 200, "{reply:?}");
    };
    respond("cancelNextEpisode", token).await;
    core.answer_next(token, true).await.unwrap();
    assert!(next.borrow().is_none());
    assert_eq!(fixture.output.calls().len(), 2);
    finish(true).await;
    let fresh = next.borrow().as_ref().unwrap().token;
    core.answer_next(token, false).await.unwrap();
    assert!(next.borrow().is_some());
    respond("playNextEpisode", fresh).await;
    core.answer_next(fresh, true).await.unwrap();
    assert_eq!(fixture.output.calls().len(), 4);
    assert!(fixture.output.calls().last().unwrap().contains("S14E04"));
    assert!(next.borrow().is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn youtube_link_queue_chapters_and_resume_through_the_router() {
    use reqwest::Method;
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::empty();
    let script = f.root.join("youtube-fixture");
    std::fs::write(&script, r#"#!/bin/sh
case "$*" in
  *search_query=*) echo '{"entries":[{"id":"UC123","channel_id":"UC123","channel":"A Channel"},{"id":"abcdefghijk","title":"Video"}]}' ;;
  *--skip-download*) echo '{"id":"abcdefghijk","title":"Video","duration":600}' ;;
  *) echo '[{"title":"Intro","start_time":0},{"title":"Main","start_time":90}]'
     echo 'https://cdn.example/video'
     echo 'https://cdn.example/audio' ;;
esac
"#).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let server = Server::with_binary(&f.data, Some(f.config(true, None)), script.to_string_lossy().into_owned()).await;
    assert_eq!(server.get("/api/catalog/video/bad").await.0, 400);
    assert_eq!(server.get("/api/catalog/search?q=cats&offset=99999").await.0, 400);
    let (_, search) = server.get("/api/catalog/search?q=A%20Channel").await;
    assert_eq!(search["channel"]["channelId"], "UC123");
    assert_eq!(search["items"].as_array().unwrap().len(), 1);
    let (_, result) = server.get("/api/catalog/video/abcdefghijk").await;
    let mut video = result["items"][0].clone();
    assert_eq!(video["title"], "Video");
    assert!(f.output.calls().is_empty());
    video["startSeconds"] = json!(42);
    let (_, added) = server.send(Method::POST, "/api/queue", video.clone()).await;
    assert_eq!(added["queue"][0]["startSeconds"], 42);
    assert_eq!(added["queue"][0]["queueId"], added["addedQueueId"]);
    server.send(Method::POST, "/api/queue", json!({"id":"mnopqrstuvw"})).await;
    let (_, next) = server.send(Method::POST, "/api/queue", json!({"id":"mnopqrstuvw","playNext":true})).await;
    assert_eq!(next["queue"][0]["id"], "mnopqrstuvw");
    assert_eq!(next["queue"].as_array().unwrap().len(), 2);
    assert!(next["addedQueueId"].is_null());
    let (code, started) = server.send(Method::POST, "/api/playback/play", next["queue"][1].clone()).await;
    assert_eq!(code, 200, "{started}");
    assert_eq!(started["nowPlaying"]["chapters"][1]["title"], "Main");
    assert_eq!(started["queue"].as_array().unwrap().len(), 1);
    assert_eq!(f.output.state().position, 42.);
    f.output.set(true, 145., 600.);
    server.gateway.core.poll().await;
    server.gateway.core.stop().await.unwrap();
    assert_eq!(saved_state(&f.data)["youtubeProgress"]["abcdefghijk"][0], 145.);
    let (_, resumed) = server.send(Method::POST, "/api/playback/play", result["items"][0].clone()).await;
    assert_eq!(resumed["nowPlaying"]["startedFrom"], 145.);
    assert_eq!(f.output.state().position, 145.);
    let seek = |token: &Value| json!({"action":"seek","seconds":0,"startToken":token});
    server.gateway.core.control(&seek(&started["nowPlaying"]["startToken"])).await.unwrap();
    assert_eq!(f.output.state().position, 145.);
    server.gateway.core.control(&seek(&resumed["nowPlaying"]["startToken"])).await.unwrap();
    assert_eq!(f.output.state().position, 0.);
}

#[tokio::test]
async fn passes_the_title_for_both_combined_and_separate_audio() {
    let fixture = Fixture::empty();
    let player = fixture.player();
    for audio in [None, Some("http://localhost/api/stream/audio")] {
        player.play_stream("http://localhost/api/stream/movie", audio, 12., Some("Kino, Teil 1")).await.unwrap();
        assert_eq!(fixture.output.calls().last().unwrap(), "play http://localhost/api/stream/movie | Kino, Teil 1 | 12");
    }
}

#[tokio::test]
async fn additional_folders_are_private_stable_and_recover_after_disconnect() -> Result<()> {
    use folders::{FolderKind, Folders};
    use std::fs;
    let fixture = Fixture::standard();
    let managed = fixture.library.parent().unwrap();
    let external = tempfile::tempdir()?;
    let root = external.path().canonicalize()?;
    let movies = root.join("Private Cinema");
    let archive = root.join("Archive");
    let shows = root.join("Television");
    for folder in [&movies, &archive] {
        fs::create_dir(folder)?;
        fs::write(folder.join("Example (2024).mp4"), b"keep")?;
    }
    fs::create_dir_all(shows.join("Pilot"))?;
    fs::write(shows.join("Pilot/Pilot S01E01.mkv"), b"episode")?;
    let player = fixture.player();
    let original = movie_id(&player, "The Matrix").await;
    let mut folders = Folders::default();
    folders.add(FolderKind::Movies, &movies, managed)?;
    folders.add(FolderKind::Movies, &archive, managed)?;
    folders.add(FolderKind::TvShows, &shows, managed)?;
    assert!(folders.add(FolderKind::TvShows, &movies, managed).is_err());
    assert!(folders.add(FolderKind::Movies, &root, managed).is_err());
    assert!(folders.add(FolderKind::Movies, &fixture.library, managed).is_err());
    folders.save(&fixture.data)?;
    player.scan_library().await?;
    assert_eq!(movie_id(&player, "The Matrix").await, original);
    let list = player.library_movies().await?;
    let ids: Vec<_> = list.iter().filter(|v| v["title"] == "Example").map(|v| v["id"].as_i64().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    let show = player.library_tvshows().await?.into_iter().find(|v| v["title"] == "Pilot").unwrap();
    let details = player.tvshow_details(show["id"].as_i64().unwrap()).await?;
    assert_eq!(details["episodes"][0]["episode"], 1);
    let status = player.folder_status(false).await?;
    assert_eq!(status["sources"][0], json!({"kind":"movies","online":true,"count":1}));
    assert!(!json!([status, list, details]).to_string().contains(root.to_str().unwrap()));
    assert_eq!(player.folder_status(true).await?["sources"][0]["path"], json!(movies));
    player.set_watched(LibraryKind::Movies, ids[0], true).await?;
    let detached = root.join("detached");
    fs::rename(&movies, &detached)?;
    fs::rename(&shows, root.join("detached-shows"))?;
    let restarted = fixture.player();
    let series = restarted.tvshow_details(show["id"].as_i64().unwrap()).await?;
    assert_eq!(series["offline"], true);
    assert_eq!(series["episodes"][0]["offline"], true);
    assert_eq!(series["recentEpisode"]["offline"], true);
    let offline = restarted.movie_details(ids[0]).await?;
    assert_eq!(offline["offline"], true);
    assert_eq!(offline["watched"], true);
    assert_eq!(restarted.movie_details(ids[1]).await?["watched"], false);
    assert!(restarted.play_library_item(LibraryKind::Movies, ids[0], false).await.is_err());
    fs::rename(&detached, &movies)?;
    restarted.scan_library().await?;
    assert_eq!(restarted.movie_details(ids[0]).await?["offline"], false);
    restarted.play_library_item(LibraryKind::Movies, ids[0], false).await?;
    folders.remove(&movies)?;
    folders.save(&fixture.data)?;
    restarted.scan_library().await?;
    assert!(restarted.movie_details(ids[0]).await.is_err());
    assert_eq!(fs::read(movies.join("Example (2024).mp4"))?, b"keep");
    folders.add(FolderKind::Movies, &movies, managed)?;
    folders.save(&fixture.data)?;
    restarted.scan_library().await?;
    assert_eq!(restarted.movie_details(ids[0]).await?["watched"], true);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_cached_item_cannot_follow_a_replaced_file_outside_its_source() -> Result<()> {
    let fixture = Fixture::standard();
    let player = fixture.player();
    let id = movie_id(&player, "The Matrix").await;
    let path = fixture.library.join(MATRIX);
    let outside = fixture.root.join("outside.mkv");
    std::fs::rename(&path, &outside)?;
    std::os::unix::fs::symlink(&outside, &path)?;
    assert!(player.play_library_item(LibraryKind::Movies, id, true).await.is_err());
    assert!(fixture.output.calls().is_empty());
    Ok(())
}

#[tokio::test]
async fn local_sidecars_are_bounded_and_manual_matches_are_reversible() {
    let f = Fixture::empty();
    f.touch("Movies/Film (1999)/feature.mp4", 100);
    let folder = f.library.join("Movies/Film (1999)");
    std::fs::write(folder.join("movie.nfo"),r#"<movie><title>Local Film</title><plot>From disk</plot><uniqueid type="tmdb">123</uniqueid></movie>"#).unwrap();
    let poster = folder.join("poster.jpg");
    std::fs::write(&poster,[0xff,0xd8,0xff,0xd9]).unwrap();
    let player = f.player();
    let item = &player.library_movies().await.unwrap()[0];
    assert_eq!(item["title"],"Local Film");
    assert_eq!(item["plot"],"From disk");
    assert!(!item.to_string().contains(f.root.to_str().unwrap()));
    let source = item["art"]["poster"].as_str().unwrap();
    assert_eq!(player.fetch_image(source).await.unwrap().bytes.len(),4);
    assert!(player.fetch_image(&format!("{source}:../")).await.is_err());
    std::fs::remove_file(&poster).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(f.root.join("outside.jpg"),&poster).unwrap();
    std::fs::write(f.root.join("outside.jpg"),[0xff,0xd8,0xff,0xd9]).unwrap();
    assert!(player.fetch_image(source).await.is_err());
    let id = item["id"].as_i64().unwrap();
    player.fix_match(true,id,Some("imdb=tt1234567".into())).await.unwrap();
    let library = f.player().inner.library().await.unwrap();
    assert_eq!(library.movie(id).unwrap().name.imdb.as_deref(),Some("tt1234567"));
    assert_eq!(library.movie(id).unwrap().name.tmdb,None);
    player.fix_match(true,id,None).await.unwrap();
    assert_eq!(player.inner.library().await.unwrap().movie(id).unwrap().name.tmdb.as_deref(),Some("123"));
}

#[test]
fn matching_untagged_names_requires_consent_and_year() {
    let mut name = parse_name("Movie (2010)");
    assert!(Want::title("movie",&name).is_none());
    name.auto = true;
    assert_eq!(title_key("movie",&name).unwrap(),"movie:name:2010:movie");
    name.year = None;
    assert!(Want::title("movie",&name).is_none());
}

#[tokio::test]
async fn progress_backups_merge_newer_entries_only() {
    let f = Fixture::empty();
    let player = f.player();
    let backup = f.root.join("backup.json");
    let entry = |time| WatchEntry { position: 11., duration: 240., updated_at: time, ..Default::default() };
    player.inner.watch.lock().items.insert("a".into(),entry(2));
    assert_eq!(player.progress_backup(backup.clone(),false).await.unwrap(),1);
    player.inner.watch.lock().items.insert("a".into(),entry(3));
    assert_eq!(player.progress_backup(backup.clone(),true).await.unwrap(),0);
    player.inner.watch.lock().items.clear();
    assert_eq!(player.progress_backup(backup.clone(),true).await.unwrap(),1);
    assert_eq!(player.inner.watch.lock().items["a"],entry(2));
    std::fs::write(&backup,b"{}").unwrap();
    assert!(player.progress_backup(backup,true).await.is_err());
    assert_eq!(player.inner.watch.lock().items["a"],entry(2));
}

// --- offline artwork -----------------------------------------------------------

#[test]
fn artwork_copies_are_sniffed_named_by_url_and_pruned_only_when_old() {
    let fixture = Fixture::empty();
    let dir = artcache::folder(&fixture.data);
    let (poster, still) = ("https://image.tmdb.org/t/p/w500/a.jpg", "https://image.tmdb.org/t/p/w500/b.png");
    assert!(artcache::store(&dir, poster, b"<html>").is_err());
    artcache::store(&dir, poster, &[0xff, 0xd8, 0xff, 0xe0, 1, 2]).unwrap();
    artcache::store(&dir, still, b"\x89PNG\r\n\x1a\nrest").unwrap();
    let image = artcache::read(&dir, poster).unwrap();
    assert_eq!((image.content_type.as_str(), image.bytes.len()), ("image/jpeg", 6));
    assert_eq!(artcache::read(&dir, still).unwrap().content_type, "image/png");
    assert!(artcache::read(&dir, "https://image.tmdb.org/t/p/w500/c.jpg").is_none());

    // A foreign file in the folder is never touched.
    std::fs::write(dir.join("notes.txt"), "keep").unwrap();
    let wanted: HashSet<String> = [poster.to_string()].into();
    artcache::prune(&dir, &wanted, Duration::from_secs(3600));
    assert!(artcache::read(&dir, still).is_some(), "too recent to prune");
    artcache::prune(&dir, &wanted, Duration::ZERO);
    assert!(artcache::read(&dir, still).is_none());
    assert!(artcache::read(&dir, poster).is_some());
    assert!(dir.join("notes.txt").exists());
}

#[tokio::test]
async fn library_artwork_is_kept_on_disk_and_served_offline() {
    let fixture = Fixture::standard();
    let player = fixture.player_with_metadata(Arc::new(FakeMetadata::default()));
    eventually(async || player.library_movies().await.unwrap()[0]["poster"] != "").await;
    let (show_id, _) = show(&player).await;
    eventually(async || player.tvshow_details(show_id).await.unwrap()["episodes"][0]["title"] == "Medicinal Fried Chicken").await;
    let library = player.inner.library().await.unwrap();
    let wanted = player.inner.view(|view| artcache::wanted(&library, view));
    let expected: HashSet<String> = [
        "https://img.example/matrix-poster.jpg",
        "https://img.example/matrix-backdrop.jpg",
        "https://img.example/sp-poster.jpg",
        "https://img.example/sp-backdrop.jpg",
        "https://img.example/sp-14-3.jpg",
    ]
    .map(String::from)
    .into();
    assert_eq!(wanted, expected);

    // img.example cannot be reached: a stored copy is what fetch_image serves.
    let url = "https://img.example/matrix-poster.jpg";
    assert!(player.fetch_image(url).await.is_err());
    artcache::store(&artcache::folder(&fixture.data), url, &[0xff, 0xd8, 0xff, 0xdb]).unwrap();
    let image = player.fetch_image(url).await.unwrap();
    assert_eq!((image.content_type.as_str(), &image.bytes[..]), ("image/jpeg", &[0xff, 0xd8, 0xff, 0xdb][..]));
}

#[tokio::test]
async fn a_slow_drive_does_not_lose_the_resume_position() {
    let fixture = Fixture::standard();
    let player = fixture.player();
    let id = movie_id(&player, "The Matrix").await;
    player.play_library_item(LibraryKind::Movies, id, true).await.unwrap();
    fixture.output.set(true, 3_000.0, 8_000.0);
    age(&player, 6);
    player.playback_state().await.unwrap();
    player.stop().await.unwrap();
    // mpv reports no position and no length until the drive has woken up.
    player.play_library_item(LibraryKind::Movies, id, true).await.unwrap();
    for (position, duration) in [(0.0, 0.0), (0.0, 8_000.0)] {
        fixture.output.set(true, position, duration);
        age(&player, 6);
        player.playback_state().await.unwrap();
        assert_eq!(player.movie_details(id).await.unwrap()["resume"]["position"], json!(3_000));
    }
    // The viewer gives up.
    player.stop().await.unwrap();
    assert_eq!(player.movie_details(id).await.unwrap()["resume"]["position"], json!(3_000));
}

#[tokio::test]
async fn an_empty_mount_point_is_an_unplugged_drive() {
    let fixture = Fixture::empty();
    let nas = fixture.root.join("nas");
    std::fs::create_dir_all(nas.join("Heat (1995)")).unwrap();
    std::fs::write(nas.join("Heat (1995)/Heat (1995).mkv"), vec![0u8; 1000]).unwrap();
    let mut folders = folders::Folders::default();
    std::fs::create_dir_all(&fixture.data).unwrap();
    folders.add(folders::FolderKind::Movies, &nas, &fixture.library).unwrap();
    folders.save(&fixture.data).unwrap();
    assert_eq!(fixture.player().library_movies().await.unwrap().len(), 1);

    std::fs::rename(&nas, fixture.root.join("away")).unwrap();
    std::fs::create_dir(&nas).unwrap();
    for _ in 0..2 {
        let player = fixture.player();
        let movies = player.library_movies().await.unwrap();
        assert_eq!((movies.len(), &movies[0]["offline"]), (1, &json!(true)));
        assert_eq!(player.folder_status(true).await.unwrap()["sources"][0]["online"], json!(false));
    }
    std::fs::remove_dir(&nas).unwrap();
    std::fs::rename(fixture.root.join("away"), &nas).unwrap();
    assert_ne!(fixture.player().library_movies().await.unwrap()[0]["offline"], json!(true));
}
