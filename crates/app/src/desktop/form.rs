//! Unsaved fields live in the window, never in the back stack or the phone snapshot.
use super::*;

#[derive(Clone)]
pub(super) struct Form {
    pub kind: &'static str,
    pub fields: Vec<(&'static str, String, bool)>,
    pub active: usize,
    pub enabled: bool,
    id: String,
}
impl Form {
    pub fn new(kind: &'static str, data: &Value) -> Self {
        let field = |name, key| (name, text(data, key).to_owned(), false);
        let secret = |name| (name, String::new(), true);
        let fields = match kind {
            "kodi" => vec![
                field("Address", "address"),
                field("Username", "username"),
                secret("Password · leave blank to keep"),
            ],
            "indexer" => vec![
                field("Name", "name"),
                field("Torznab URL", "baseUrl"),
                secret("API key · optional"),
            ],
            "wireguard" => vec![secret("Paste a WireGuard configuration")],
            "nordvpn" => vec![secret("NordVPN access token"), field("Country · optional", "country")],
            _ => vec![secret("TMDB access token")],
        };
        Self {
            kind,
            fields,
            active: 0,
            enabled: data["enabled"] != false,
            id: text(data, "id").to_owned(),
        }
    }
    pub fn payload(&self, test: bool) -> (&'static str, String, Value) {
        let s = |i: usize| self.fields[i].1.as_str();
        let put = |path: &str, body| ("PUT", path.to_string(), body);
        match self.kind {
            "kodi" => {
                let body = json!({"address":s(0),"username":s(1),"password":s(2)});
                if test {
                    ("POST", "/api/settings/kodi/test".into(), body)
                } else {
                    put("/api/settings/kodi", body)
                }
            }
            "indexer" => {
                let body = json!({"name":s(0),"type":"torznab","baseUrl":s(1),"apiKey":s(2),"enabled":self.enabled});
                if self.id.is_empty() {
                    ("POST", "/api/media/v1/settings/indexers".into(), body)
                } else {
                    put(&format!("/api/media/v1/settings/indexers/{}", encode(&self.id)), body)
                }
            }
            "wireguard" => put("/api/vpn/config", json!({"provider":"wireguard","config":s(0)})),
            "nordvpn" => put(
                "/api/vpn/config",
                json!({"provider":"nordvpn","token":s(0).trim(),"country":(!s(1).is_empty()).then(||s(1))}),
            ),
            _ => put("/api/media/v1/settings/tmdb", json!({"token":s(0).trim()})),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_are_blank_on_edit_and_never_part_of_a_route() {
        let saved =
            json!({"id":"source/1","name":"Fixture","baseUrl":"https://example.test","apiKey":"secret","password":"secret"});
        let mut source = Form::new("indexer", &saved);
        assert!(source.fields[2].1.is_empty() && source.fields[2].2);
        source.fields[2].1 = "replacement".into();
        let (method, path, body) = source.payload(false);
        assert_eq!(method, "PUT");
        assert_eq!(path, "/api/media/v1/settings/indexers/source%2F1");
        assert_eq!(body["apiKey"], "replacement");
        let kodi = Form::new("kodi", &saved);
        assert_eq!(kodi.payload(true).1, "/api/settings/kodi/test");
        assert_eq!(kodi.payload(false).2["password"], "");
        assert!(Form::new("nordvpn", &Value::Null).payload(false).2["country"].is_null());
    }
}
