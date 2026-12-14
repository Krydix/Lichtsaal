use super::*;
use std::io::Read;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Sidecars {
    pub plot: String,
    poster: Option<PathBuf>,
    fanart: Option<PathBuf>,
}

fn regular(path: &Path, root: &Path, limit: u64) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= limit)
        && path.canonicalize().is_ok_and(|p| p.starts_with(root))
}

pub(super) fn read(mut name: ParsedName, path: &Path, root: &Path, file: Option<&Path>) -> ParsedName {
    let loose = file == Some(path);
    let sibling = |label: &str| {
        if loose {
            path.with_file_name(format!("{}-{label}.jpg", file_stem(path)))
        } else {
            path.join(format!("{label}.jpg"))
        }
    };
    let art = |label| {
        let p = sibling(label);
        regular(&p, root, IMAGE_MAX_BYTES as u64).then_some(p)
    };
    name.local.poster = art("poster");
    name.local.fanart = art("fanart");
    let fallback = path.join(if file.is_some() { "movie.nfo" } else { "tvshow.nfo" });
    let candidates = file
        .map(|p| p.with_extension("nfo"))
        .into_iter()
        .chain((!loose).then_some(fallback));
    for nfo in candidates {
        if !regular(&nfo, root, 524288) {
            continue;
        }
        let mut xml = String::new();
        if std::fs::File::open(nfo)
            .and_then(|f| f.take(524289).read_to_string(&mut xml))
            .is_err()
            || xml.len() > 524288
        {
            continue;
        }
        let Ok(document) = roxmltree::Document::parse(&xml) else {
            continue;
        };
        let node = document.root_element();
        if !matches!(node.tag_name().name(), "movie" | "tvshow") {
            continue;
        }
        let tagged = name.tmdb.is_some() || name.imdb.is_some();
        for child in node.children().filter(|n| n.is_element()) {
            let text = child.text().unwrap_or("").trim();
            if text.is_empty() {
                continue;
            }
            match child.tag_name().name() {
                "title" => name.title = text.chars().take(512).collect(),
                "plot" => name.local.plot = text.chars().take(8192).collect(),
                "year" => name.year = plausible_year(text).or(name.year),
                tag if !tagged => {
                    let source = match tag {
                        "uniqueid" => child.attribute("type").unwrap_or(""),
                        "id" | "imdbid" => "imdb",
                        "tmdbid" => "tmdb",
                        _ => continue,
                    };
                    if let Some((tmdb, id)) = parse_tag(&format!("{source}={text}")) {
                        if tmdb {
                            name.tmdb = Some(id);
                        } else {
                            name.imdb = Some(id);
                        }
                    }
                }
                _ => {}
            }
        }
        break;
    }
    name
}

impl Sidecars {
    fn path(&self, label: &str) -> Option<&Path> {
        match label {
            "poster" => self.poster.as_deref(),
            "fanart" => self.fanart.as_deref(),
            _ => None,
        }
    }

    pub(super) fn url(&self, kind: &str, id: i64, label: &str, fallback: &str) -> String {
        if self.path(label).is_some() {
            format!("lichtsaal-art:{kind}:{id}:{label}")
        } else {
            fallback.to_string()
        }
    }
}

pub(super) fn image(library: &Library, source: &str, managed: &Path) -> Result<PlayerImage> {
    let missing = || anyhow!("Artwork not found.");
    let mut parts = source.split(':');
    let kind = parts.next().ok_or_else(missing)?;
    let id = parts.next().and_then(|s| s.parse().ok()).ok_or_else(missing)?;
    let label = parts.next().ok_or_else(missing)?;
    if parts.next().is_some() {
        return Err(missing());
    }
    let (key, name) = match kind {
        "movie" => library.movie(id).map(|m| (&m.key, &m.name)),
        "tv" => library.show(id).map(|m| (&m.key, &m.name)),
        _ => None,
    }
    .ok_or_else(missing)?;
    let stored = name.local.path(label).ok_or_else(missing)?;
    let path = library.playable_path(key, stored, managed)?;
    if stored.is_symlink() {
        return Err(missing());
    }
    let mut data = vec![];
    std::fs::File::open(path)
        .and_then(|f| f.take(IMAGE_MAX_BYTES as u64 + 1).read_to_end(&mut data))
        .map_err(|_| missing())?;
    if data.len() > IMAGE_MAX_BYTES || !data.starts_with(&[0xff, 0xd8, 0xff]) {
        return Err(missing());
    }
    Ok(PlayerImage {
        content_type: "image/jpeg".into(),
        bytes: data.into(),
    })
}
