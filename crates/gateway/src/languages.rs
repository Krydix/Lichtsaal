//! Selection policy shared by mpv and Kodi. Player-local track IDs are never
//! stored in preferences, since even adjacent episodes can reorder tracks.
use crate::OutputOption;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Off,
    #[default]
    Automatic,
    Always,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Languages {
    pub audio: String,
    pub subtitles: Mode,
    pub subtitle_language: String,
}
impl Default for Languages {
    fn default() -> Self {
        Self { audio: "original".into(), subtitles: Mode::Automatic, subtitle_language: "en".into() }
    }
}

// ISO 639-1 followed by terminological and (where different) bibliographic codes.
const CODES: &str = "
aa:aar ab:abk ae:ave af:afr ak:aka am:amh an:arg ar:ara as:asm av:ava ay:aym az:aze ba:bak be:bel
bg:bul bh:bih bi:bis bm:bam bn:ben bo:bod/tib br:bre bs:bos ca:cat ce:che ch:cha co:cos cr:cre
cs:ces/cze cu:chu cv:chv cy:cym/wel da:dan de:deu/ger dv:div dz:dzo ee:ewe el:ell/gre en:eng eo:epo es:spa
et:est eu:eus/baq fa:fas/per ff:ful fi:fin fj:fij fo:fao fr:fra/fre fy:fry ga:gle gd:gla gl:glg gn:grn
gu:guj gv:glv ha:hau he:heb hi:hin ho:hmo hr:hrv ht:hat hu:hun hy:hye/arm hz:her ia:ina id:ind
ie:ile ig:ibo ii:iii ik:ipk io:ido is:isl/ice it:ita iu:iku ja:jpn jv:jav ka:kat/geo kg:kon ki:kik
kj:kua kk:kaz kl:kal km:khm kn:kan ko:kor kr:kau ks:kas ku:kur kv:kom kw:cor ky:kir la:lat
lb:ltz lg:lug li:lim ln:lin lo:lao lu:lub lt:lit lv:lav mg:mlg mh:mah mi:mri/mao mk:mkd/mac ml:mal
mn:mon mr:mar ms:msa/may mt:mlt my:mya/bur na:nau nb:nob nd:nde ne:nep ng:ndo nl:nld/dut nn:nno no:nor
nr:nbl nv:nav ny:nya oc:oci oj:oji om:orm or:ori os:oss pa:pan pi:pli pl:pol ps:pus pt:por
qu:que rm:roh rn:run ro:ron/rum ru:rus rw:kin sa:san sc:srd sd:snd se:sme sg:sag si:sin sk:slk/slo sl:slv
sm:smo sn:sna so:som sq:sqi/alb sr:srp ss:ssw st:sot su:sun sv:swe sw:swa ta:tam te:tel tg:tgk
th:tha ti:tir tk:tuk tl:tgl tn:tsn to:ton tr:tur ts:tso tt:tat tw:twi ty:tah ug:uig uk:ukr
ur:urd uz:uzb ve:ven vi:vie vo:vol wa:wln wo:wol xh:xho yi:yid yo:yor za:zha zh:zho/chi zu:zul";

pub fn codes() -> impl Iterator<Item = &'static str> {
    CODES.split_whitespace().map(|s| &s[..2])
}

pub(crate) fn language(value: &str) -> String {
    let code = value.split(['-', '_']).next().unwrap_or("").trim().to_ascii_lowercase();
    match code.as_str() {
        "und" | "mul" | "zxx" => String::new(),
        "fil" => "tl".into(),
        _ if code.len() == 3 => CODES
            .split_whitespace()
            .find(|s| s[3..].split('/').any(|alias| alias == code))
            .map_or(code, |s| s[..2].to_owned()),
        _ => code,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Match {
    language: String,
    forced: bool,
    hearing_impaired: bool,
    visual_impaired: bool,
    commentary: bool,
    channels: i64,
}

fn profile(t: &Value) -> Match {
    let title = t["title"].as_str().unwrap_or("").to_lowercase();
    let mut m: Match = serde_json::from_value(t.clone()).unwrap_or_default();
    m.language = language(&m.language);
    m.forced |= title.contains("forced");
    m.hearing_impaired |= title.contains("sdh");
    m.commentary |= title.contains("commentary") || title.contains("kommentar");
    m
}
pub fn normalize(options: &mut Value, original: &str) {
    let original = language(original);
    for t in options["tracks"].as_array_mut().into_iter().flatten() {
        let m = profile(t);
        t["original"] = json!(
            t["kind"] == "audio"
                && ((!original.is_empty() && m.language == original)
                    || t["title"].as_str().unwrap_or("").to_lowercase().contains("original"))
        );
        t.as_object_mut().unwrap().extend(serde_json::to_value(m).unwrap().as_object().unwrap().clone());
    }
}

pub fn remember(options: &Value, command: &OutputOption) -> Option<(&'static str, Value)> {
    let (kind, id) = match command {
        OutputOption::Audio { id } => ("audio", *id),
        OutputOption::Sub { id: Some(id) } => ("sub", *id),
        OutputOption::Sub { id: None } => return Some(("sub", json!("off"))),
        _ => return None,
    };
    let track = options["tracks"].as_array()?.iter().find(|t| t["kind"] == kind && t["id"] == id)?;
    let m = profile(track);
    (!m.language.is_empty()).then(|| (kind, json!(m)))
}

pub fn select_with_system(options: &Value, prefs: &Languages, series: &Value, system: &str) -> Vec<OutputOption> {
    let Some(list) = options["tracks"].as_array() else { return vec![] };
    let tracks: Vec<_> = list.iter().filter_map(|t| Some((t, t["id"].as_i64()?, profile(t)))).collect();
    let best = |kind: &str| {
        let saved = serde_json::from_value::<Match>(series[kind].clone()).ok()?;
        tracks
            .iter()
            .filter(|(t, _, m)| {
                t["kind"] == kind
                    && m.language == saved.language
                    && m.forced == saved.forced
                    && m.commentary == saved.commentary
                    && m.visual_impaired == saved.visual_impaired
            })
            .max_by_key(|(_, _, m)| (m.hearing_impaired == saved.hearing_impaired, m.channels == saved.channels))
    };
    let mut changes = Vec::new();
    let audio = best("audio")
        .or_else(|| {
            tracks.iter().filter(|(t, _, m)| t["kind"] == "audio" && !m.commentary && !m.visual_impaired).max_by_key(
                |(t, _, m)| {
                    (
                        m.language == prefs.audio,
                        t["original"] == true,
                        !system.is_empty() && m.language == system,
                        t["default"] == true,
                        t["selected"] == true,
                        std::cmp::Reverse(t["id"].as_i64()),
                    )
                },
            )
        })
        .or_else(|| tracks.iter().find(|(t, _, _)| t["kind"] == "audio" && t["selected"] == true));
    if let Some((t, id, _)) = audio
        && t["selected"] != true
    {
        changes.push(OutputOption::Audio { id: *id });
    }
    let audio_lang = audio.map_or("", |(_, _, m)| m.language.as_str());
    let sub = if series["sub"] == "off" {
        None
    } else {
        best("sub").or_else(|| {
            if prefs.subtitles == Mode::Off {
                return None;
            }
            let full =
                prefs.subtitles == Mode::Always || (!audio_lang.is_empty() && audio_lang != prefs.subtitle_language);
            tracks
                .iter()
                .filter(|(t, _, m)| {
                    t["kind"] == "sub" && m.language == prefs.subtitle_language && (full || m.forced) && !m.commentary
                })
                .max_by_key(|(t, _, m)| (!m.forced, !m.hearing_impaired, t["default"] == true, t["selected"] == true))
        })
    };
    let desired = sub.map(|(_, id, _)| *id);
    let current = tracks.iter().find(|(t, _, _)| t["kind"] == "sub" && t["selected"] == true).map(|(_, id, _)| *id);
    if current != desired {
        changes.push(OutputOption::Sub { id: desired });
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutputOption::*;
    fn select(options: &Value, prefs: &Languages, series: &Value) -> Vec<OutputOption> {
        select_with_system(options, prefs, series, "")
    }

    #[test]
    fn missing_original_prefers_system_over_container_default() {
        let mut options = json!({"tracks":[
            {"id":1,"kind":"audio","language":"ita","default":true,"selected":true},
            {"id":2,"kind":"audio","language":"eng"},
            {"id":3,"kind":"audio","language":"eng","title":"Commentary"}
        ]});
        normalize(&mut options, "");
        let prefs = Languages::default();
        let sys = language("en-US");
        assert_eq!(select_with_system(&options, &prefs, &Value::Null, &sys), vec![Audio {id:2}]);
        let saved = json!({"audio":{"language":"it"}});
        assert!(select_with_system(&options, &prefs, &saved, &sys).is_empty());
        normalize(&mut options, "it");
        assert!(select_with_system(&options, &prefs, &Value::Null, &sys).is_empty());
        let explicit = Languages { audio: "en".into(), ..prefs };
        assert_eq!(select_with_system(&options, &explicit, &Value::Null, &sys), vec![Audio {id:2}]);
    }

    fn tracks() -> Value {
        let mut options = json!({"tracks":[
            {"id":1,"kind":"audio","language":"deu","selected":true},
            {"id":2,"kind":"audio","language":"JPN"},
            {"id":3,"kind":"audio","language":"eng","title":"Commentary"},
            {"id":4,"kind":"sub","language":"en-US","forced":true},
            {"id":5,"kind":"sub","language":"eng","title":"English SDH"},
            {"id":6,"kind":"sub","language":"eng"}
        ]});
        normalize(&mut options, "ja");
        options
    }

    #[test]
    fn original_audio_and_automatic_subtitles_prefer_full_translations() {
        let options = tracks();
        assert_eq!(select(&options, &Languages::default(), &Value::Null), vec![Audio { id: 2 }, Sub { id: Some(6) }]);
        let mut prefs = Languages { audio: "de".into(), ..Default::default() };
        assert_eq!(select(&options, &prefs, &Value::Null), vec![Sub { id: Some(6) }]);
        prefs.audio = "en".into();
        assert_eq!(select(&options, &prefs, &Value::Null), vec![Audio { id: 2 }, Sub { id: Some(6) }]);
        assert_eq!(language("ger"), "de");
        assert_eq!(language("fre"), "fr");
        assert_eq!(language("und"), "");
    }

    #[test]
    fn automatic_respects_forced_subtitles_and_off_is_absolute() {
        let mut options = tracks();
        options["tracks"][1]["language"] = json!("en");
        let mut prefs = Languages::default();
        assert_eq!(select(&options, &prefs, &Value::Null), vec![Audio { id: 2 }, Sub { id: Some(4) }]);
        prefs.subtitles = Mode::Always;
        assert_eq!(select(&options, &prefs, &Value::Null), vec![Audio { id: 2 }, Sub { id: Some(6) }]);
        prefs.subtitles = Mode::Off;
        options["tracks"][3]["selected"] = json!(true);
        assert_eq!(select(&options, &prefs, &Value::Null), vec![Audio { id: 2 }, Sub { id: None }]);
    }

    #[test]
    fn episode_choices_follow_characteristics_when_ids_change() {
        let mut options = tracks();
        let (_, sub) = remember(&options, &Sub { id: Some(5) }).unwrap();
        let (_, audio) = remember(&options, &Audio { id: 1 }).unwrap();
        assert!(sub.get("id").is_none());
        options["tracks"][4]["id"] = json!(11);
        assert_eq!(
            select(&options, &Languages::default(), &json!({"audio":audio,"sub":sub})),
            vec![Sub { id: Some(11) }]
        );
        assert_eq!(select(&options, &Languages::default(), &json!({"sub":"off"})), vec![Audio { id: 2 }]);
    }
}
