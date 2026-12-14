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
    time::{Duration, Instant},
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Display {
    pub phones: usize,
    pub invite: bool,
    pub browse: Option<Arc<Browse>>,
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
    assistant: Option<(Arc<Browse>, Instant)>,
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
        let assistant = self.assistant.as_ref().map(|(page, _)| page.clone());
        Display {
            phones: self.active.len(),
            invite: self.invite.is_some(),
            assistant: assistant.is_some(),
            browse: assistant.or_else(|| self.browse.clone()),
        }
    }

    /// The latest presenter owns the TV: an assistant's page replaces a
    /// phone's, and a later claim from a phone replaces the assistant's.
    fn present(&mut self, page: Browse, until: Instant) {
        if self.owner.is_some() {
            self.release();
        }
        self.assistant = Some((Arc::new(page), until));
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
        self.change(|room| room.present(page, Instant::now() + hold));
        Ok(())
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
        let page = |section: &str| Browse { section: section.into(), ..Default::default() };
        room.apply("phone".into(), msg('a', Action::Claim, 0), start).unwrap();
        room.present(page("Tonight"), start + Duration::from_secs(600));
        let shown = room.display();
        assert!(shown.assistant);
        assert_eq!(shown.browse.unwrap().section, "Tonight");
        // The phone lost its claim, so its stale updates stay off the TV.
        room.apply("phone".into(), msg('a', Action::Update, 1), start).unwrap();
        assert_eq!(room.display().browse.unwrap().section, "Tonight");
        room.expire(start + Duration::from_secs(300));
        assert_eq!((room.display().phones, room.display().assistant), (0, true));
        room.apply("phone".into(), msg('b', Action::Claim, 0), start + Duration::from_secs(301)).unwrap();
        assert_eq!((room.display().assistant, room.display().browse.unwrap().section.as_str()), (false, "b"));
        room.present(page("Later"), start + Duration::from_secs(400));
        room.expire(start + Duration::from_secs(400));
        assert_eq!(room.display(), Display::default());
        let screen = Screen::default();
        assert!(screen.present(Browse { cards: vec![Card::default(); 9], ..Default::default() }, LIVE).is_err());
        screen.present(page("Now"), LIVE).unwrap();
        assert!(screen.dismiss() && !screen.dismiss());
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
        assert_eq!(tv.borrow().browse.as_ref().unwrap().cards[0].title, "Test");
        let forget = Request::delete("/api/pair")
            .header("cookie", cookie)
            .body(Body::empty())
            .unwrap();
        assert_eq!(app.oneshot(forget).await.unwrap().status(), 200);
        assert_eq!(*tv.borrow(), Display::default());
    }
}
