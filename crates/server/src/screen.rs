//! Ephemeral, paired browsing sessions. Only explicit claims transfer the TV.
use crate::pairing::Pairing;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::watch;

const LIVE: Duration = Duration::from_secs(16);
const INVITE: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Card {
    pub title: String,
    pub meta: String,
    pub description: String,
    pub art: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Browse {
    pub section: String,
    pub wide: bool,
    pub detail: bool,
    pub cards: Vec<Card>,
}

/// An assistant's A2UI surface, resolved for drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub root: a2ui::Node,
    /// When the last message changed it.
    pub as_of: SystemTime,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    Titles(Arc<Browse>),
    Board(Arc<Board>),
}

impl Page {
    pub fn titles(&self) -> Option<&Browse> {
        match self {
            Page::Titles(browse) => Some(browse),
            Page::Board(_) => None,
        }
    }
}

/// What an assistant put on the TV. A board keeps its surface so later
/// calls can update it in place.
enum Assistant {
    Titles(Arc<Browse>),
    Board(a2ui::Surface, Arc<Board>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Display {
    pub phones: usize,
    pub invite: bool,
    pub page: Option<Page>,
    /// The page comes from an assistant and needs no connected phone.
    pub assistant: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    Presence,
    Claim,
    Update,
    Release,
    Invite,
    Dismiss,
    Leave,
}

#[derive(Deserialize)]
struct Message {
    session: String,
    action: Action,
    #[serde(default)]
    revision: u64,
    browse: Option<Browse>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Session {
    device: String,
    tab: String,
}

#[derive(Default)]
struct Room {
    active: HashMap<Session, Instant>,
    owner: Option<Session>,
    revision: u64,
    browse: Option<Arc<Browse>>,
    invite: Option<Instant>,
    /// What an assistant put on the TV, and until when.
    assistant: Option<(Assistant, Instant)>,
}

fn oversized(b: &Browse) -> bool {
    b.cards.len() > 8
        || b.section.len() > 256
        || b.cards
            .iter()
            .any(|c| c.title.len() > 1024 || c.meta.len() > 768 || c.description.len() > 2400 || c.art.len() > 2048)
}

impl Room {
    fn release(&mut self) {
        self.owner = None;
        self.browse = None;
        self.revision += 1;
    }

    fn expire(&mut self, now: Instant) {
        self.active.retain(|_, seen| now.duration_since(*seen) < LIVE);
        if self.owner.as_ref().is_some_and(|s| !self.active.contains_key(s)) {
            self.release();
        }
        if self.active.is_empty() || self.invite.is_some_and(|at| now.duration_since(at) >= INVITE) {
            self.invite = None;
        }
        if self.assistant.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.assistant = None;
        }
    }

    fn display(&self) -> Display {
        let assistant = self.assistant.as_ref().map(|(shown, _)| match shown {
            Assistant::Titles(page) => Page::Titles(page.clone()),
            Assistant::Board(_, board) => Page::Board(board.clone()),
        });
        Display {
            phones: self.active.len(),
            invite: self.invite.is_some(),
            assistant: assistant.is_some(),
            page: assistant.or_else(|| self.browse.clone().map(Page::Titles)),
        }
    }

    /// The latest presenter owns the TV: an assistant's page replaces a
    /// phone's, and a later claim from a phone replaces the assistant's.
    fn present(&mut self, page: Assistant, until: Instant) {
        if self.owner.is_some() {
            self.release();
        }
        self.assistant = Some((page, until));
    }

    /// Applies an assistant's A2UI messages to its surface; `None` when they deleted it.
    fn project(&mut self, messages: &[Value], now: Instant, until: Instant) -> Result<Option<(String, usize)>, Vec<a2ui::Problem>> {
        self.expire(now);
        let current = match &self.assistant {
            Some((Assistant::Board(surface, _), _)) => Some(surface),
            _ => None,
        };
        let had = current.is_some();
        match a2ui::apply(current, messages)? {
            a2ui::Outcome::Shown { surface, root } => {
                let shown = (surface.id().to_string(), root.count());
                self.present(Assistant::Board(*surface, Arc::new(Board { root, as_of: SystemTime::now() })), until);
                Ok(Some(shown))
            }
            a2ui::Outcome::Deleted => {
                if had {
                    self.assistant = None;
                }
                Ok(None)
            }
        }
    }

    fn apply(&mut self, device: String, message: Message, now: Instant) -> Result<Value, StatusCode> {
        self.expire(now);
        let id = Session {
            device,
            tab: message.session,
        };
        if id.tab.len() != 32 || !id.tab.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(StatusCode::BAD_REQUEST);
        }
        if message.browse.as_ref().is_some_and(oversized) {
            return Err(StatusCode::BAD_REQUEST);
        }
        if !self.active.contains_key(&id) && self.active.len() >= 256 {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        self.active.insert(id.clone(), now);
        let current = self.owner.as_ref() == Some(&id) && message.revision == self.revision;
        match message.action {
            Action::Claim => {
                self.revision += 1;
                self.owner = Some(id.clone());
                self.browse = Some(Arc::new(message.browse.unwrap_or_default()));
                self.invite = None;
                self.assistant = None;
            }
            Action::Update if current => self.browse = Some(Arc::new(message.browse.unwrap_or_default())),
            Action::Release if current => self.release(),
            Action::Invite => self.invite = Some(now),
            Action::Dismiss => self.invite = None,
            Action::Leave => {
                self.active.remove(&id);
                self.expire(now);
            }
            _ => {}
        }
        Ok(
            json!({"mine":self.owner.as_ref() == Some(&id),"claimed": self.owner.is_some(),
            "revision": self.revision, "invite": self.invite.is_some(), "phones": self.active.len()}),
        )
    }
}

#[derive(Clone)]
pub struct Screen {
    room: Arc<parking_lot::Mutex<Room>>,
    tx: watch::Sender<Display>,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            room: Default::default(),
            tx: watch::channel(Display::default()).0,
        }
    }
}

impl Screen {
    pub fn subscribe(&self) -> watch::Receiver<Display> {
        self.tx.subscribe()
    }

    fn change<T>(&self, f: impl FnOnce(&mut Room) -> T) -> T {
        let mut room = self.room.lock();
        let result = f(&mut room);
        let next = room.display();
        self.tx.send_if_modified(|old| {
            if *old == next {
                return false;
            }
            *old = next;
            true
        });
        result
    }

    /// Shows an assistant's page for `hold`. `Err` when it is too large for the TV.
    pub fn present(&self, page: Browse, hold: Duration) -> Result<(), StatusCode> {
        if oversized(&page) {
            return Err(StatusCode::BAD_REQUEST);
        }
        self.change(|room| room.present(Assistant::Titles(Arc::new(page)), Instant::now() + hold));
        Ok(())
    }

    /// Applies an assistant's A2UI messages and holds the surface for `hold`
    /// from now. Returns the surface id and its size, or `None` once deleted.
    /// Nothing changes when any message is invalid.
    pub fn project(&self, messages: &[Value], hold: Duration) -> Result<Option<(String, usize)>, Vec<a2ui::Problem>> {
        let now = Instant::now();
        self.change(|room| room.project(messages, now, now + hold))
    }

    /// Takes an assistant's page off the TV. `false` when there was none.
    pub fn dismiss(&self) -> bool {
        self.change(|room| room.assistant.take().is_some())
    }

    pub(crate) fn joined(&self) {
        self.change(|room| room.invite = None);
    }

    pub(crate) fn retain(&self, valid: impl Fn(&str) -> bool) {
        self.change(|room| {
            room.active.retain(|id, _| valid(&id.device));
            room.expire(Instant::now());
        });
    }

    pub(crate) async fn run(self) {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.change(|room| room.expire(Instant::now()));
        }
    }
}

pub(crate) fn router(pairing: Pairing) -> Router {
    Router::new()
        .route("/api/screen", post(sync))
        .layer(DefaultBodyLimit::max(48000))
        .with_state(pairing)
}

async fn sync(State(pairing): State<Pairing>, headers: HeaderMap, Json(msg): Json<Message>) -> Result<Json<Value>, StatusCode> {
    pairing
        .with_device(&headers, |key| {
            pairing.screen.change(|room| room.apply(key, msg, Instant::now()))
        })
        .await?
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        extract::Request,
    };
    use tower::ServiceExt;

    fn msg(tab: char, action: Action, revision: u64) -> Message {
        Message {
            session: tab.to_string().repeat(32),
            action,
            revision,
            browse: Some(Browse {
                section: tab.to_string(),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn only_a_claim_can_switch_presenters_and_updates_are_fenced() {
        let mut room = Room::default();
        let now = Instant::now();
        let send = |r: &mut Room, tab, action, revision| r.apply("same cookie".into(), msg(tab, action, revision), now).unwrap();
        send(&mut room, 'a', Action::Claim, 0);
        let other = send(&mut room, 'b', Action::Presence, 0);
        assert_eq!(
            other,
            json!({"phones":2,"mine":false,"claimed":true,"invite":false,"revision":1})
        );
        send(&mut room, 'b', Action::Update, 1);
        assert_eq!(room.browse.as_ref().unwrap().section, "a");
        send(&mut room, 'b', Action::Claim, 1);
        send(&mut room, 'a', Action::Release, 1);
        send(&mut room, 'a', Action::Update, 2);
        assert_eq!(room.browse.as_ref().unwrap().section, "b");
        send(&mut room, 'a', Action::Claim, 2);
        send(&mut room, 'a', Action::Release, 1);
        assert_eq!(room.browse.as_ref().unwrap().section, "a");
        send(&mut room, 'a', Action::Release, 3);
        assert_eq!(
            room.display(),
            Display {
                phones: 2,
                ..Default::default()
            }
        );
    }

    #[test]
    fn an_assistant_presents_without_a_phone_until_it_expires_or_a_phone_claims() {
        let mut room = Room::default();
        let start = Instant::now();
        let page = |section: &str| Assistant::Titles(Arc::new(Browse { section: section.into(), ..Default::default() }));
        room.apply("phone".into(), msg('a', Action::Claim, 0), start).unwrap();
        room.present(page("Tonight"), start + Duration::from_secs(600));
        let shown = room.display();
        assert!(shown.assistant);
        assert_eq!(shown.page.unwrap().titles().unwrap().section, "Tonight");
        // The phone lost its claim, so its stale updates stay off the TV.
        room.apply("phone".into(), msg('a', Action::Update, 1), start).unwrap();
        assert_eq!(room.display().page.unwrap().titles().unwrap().section, "Tonight");
        room.expire(start + Duration::from_secs(300));
        assert_eq!((room.display().phones, room.display().assistant), (0, true));
        room.apply("phone".into(), msg('b', Action::Claim, 0), start + Duration::from_secs(301)).unwrap();
        assert_eq!((room.display().assistant, room.display().page.unwrap().titles().unwrap().section.as_str()), (false, "b"));
        room.present(page("Later"), start + Duration::from_secs(400));
        room.expire(start + Duration::from_secs(400));
        assert_eq!(room.display(), Display::default());
        let screen = Screen::default();
        assert!(screen.present(Browse { cards: vec![Card::default(); 9], ..Default::default() }, LIVE).is_err());
        screen.present(Browse { section: "Now".into(), ..Default::default() }, LIVE).unwrap();
        assert!(screen.dismiss() && !screen.dismiss());
    }

    #[test]
    fn an_assistant_board_updates_in_place_until_it_expires() {
        let mut room = Room::default();
        let start = Instant::now();
        let until = start + Duration::from_secs(60);
        let v = |kind: &str, body: Value| json!({"version": "1.0", kind: body});
        let create = v("createSurface", json!({"surfaceId": "evening", "components": [{"id": "root", "component": "Text", "text": {"@path": "/next"}}], "dataModel": {"next": "U8 in 2 min"}}));
        let refresh = v("updateDataModel", json!({"surfaceId": "evening", "path": "/next", "value": "U8 in 1 min"}));
        let text = |room: &Room| match room.display().page {
            Some(Page::Board(board)) => match &board.root.kind {
                a2ui::Kind::Text(text) => text.blocks[0].runs[0].text.clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        // Data alone has nothing to update yet, and a failed call changes nothing.
        assert!(room.project(std::slice::from_ref(&refresh), start, until).is_err());
        room.present(page_titles(), until);
        assert!(room.project(&[create.clone(), json!({"version": "1.0", "updateDataModel": {}})], start, until).is_err());
        assert!(matches!(room.display().page, Some(Page::Titles(_))));
        assert_eq!(room.project(std::slice::from_ref(&create), start, until).unwrap(), Some(("evening".into(), 1)));
        assert_eq!(text(&room), "U8 in 2 min");
        let later = start + Duration::from_secs(50);
        room.project(std::slice::from_ref(&refresh), later, later + Duration::from_secs(60)).unwrap();
        assert_eq!(text(&room), "U8 in 1 min");
        // The refresh restarted the hold.
        room.expire(start + Duration::from_secs(100));
        assert!(room.display().assistant);
        room.expire(start + Duration::from_secs(111));
        assert_eq!(room.display(), Display::default());
        let gone = room.project(&[refresh], start + Duration::from_secs(112), until).unwrap_err();
        assert!(gone[0].message.contains("createSurface"), "{gone:?}");
        room.project(&[create], start, until).unwrap();
        assert_eq!(room.project(&[v("deleteSurface", json!({"surfaceId": "evening"}))], start, until).unwrap(), None);
        assert_eq!(room.display(), Display::default());
    }

    fn page_titles() -> Assistant {
        Assistant::Titles(Arc::new(Browse { section: "Tonight".into(), ..Default::default() }))
    }

    #[test]
    fn invite_is_temporary_and_absent_phones_lose_their_claim() {
        let mut room = Room::default();
        let start = Instant::now();
        let send = |r: &mut Room, tab: char, action, secs| {
            r.apply(tab.to_string(), msg('a', action, 0), start + Duration::from_secs(secs))
                .unwrap()
        };
        send(&mut room, 'a', Action::Claim, 0);
        send(&mut room, 'b', Action::Invite, 1);
        assert!(room.display().invite);
        assert_eq!(room.display().phones, 2);
        send(&mut room, 'b', Action::Dismiss, 2);
        assert!(!room.display().invite);
        assert!(room.owner.is_some());
        send(&mut room, 'b', Action::Invite, 3);
        for at in (10..=70).step_by(10) {
            send(&mut room, 'b', Action::Presence, at);
        }
        assert_eq!(
            room.display(),
            Display {
                phones: 1,
                ..Default::default()
            }
        );
        room.expire(start + Duration::from_secs(86));
        assert_eq!(room.display(), Display::default());
        send(&mut room, 'b', Action::Claim, 87);
        send(&mut room, 'b', Action::Leave, 88);
        assert_eq!(room.display(), Display::default());
    }

    #[tokio::test]
    async fn paired_remotes_only_and_revocation_clears_the_tv() {
        let dir = tempfile::tempdir().unwrap();
        let pairing = Pairing::new(dir.path().join("devices.json")).unwrap();
        let tv = pairing.screen.subscribe();
        let app = pairing.protect(router(pairing.clone()));
        let post = |path: &str, cookie: &str, body: Value| {
            app.clone().oneshot(
                Request::post(path)
                    .header("cookie", cookie)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
        };
        let claim = json!({"session":"a".repeat(32),"action":"claim","browse":{"section":"Library","cards":[{"title":"Test"}]}});
        assert_eq!(post("/api/screen", "", claim.clone()).await.unwrap().status(), 401);
        let login = post("/api/pair", "", json!({"code":pairing.remote})).await.unwrap();
        let cookie = login.headers()["set-cookie"].to_str().unwrap();
        let mut invalid = claim.clone();
        invalid["browse"]["cards"][0]["path"] = json!("private");
        assert_eq!(post("/api/screen", cookie, invalid).await.unwrap().status(), 422);
        let reply = post("/api/screen", cookie, claim).await.unwrap();
        let data: Value = serde_json::from_slice(&to_bytes(reply.into_body(), 1024).await.unwrap()).unwrap();
        assert_eq!(data["mine"], true);
        assert_eq!(tv.borrow().page.as_ref().unwrap().titles().unwrap().cards[0].title, "Test");
        let forget = Request::delete("/api/pair")
            .header("cookie", cookie)
            .body(Body::empty())
            .unwrap();
        assert_eq!(app.oneshot(forget).await.unwrap().status(), 200);
        assert_eq!(*tv.borrow(), Display::default());
    }
}
