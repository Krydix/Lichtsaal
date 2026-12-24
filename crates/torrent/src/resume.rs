//! Remembers which pieces were verified, so that a restart or a VPN reconnect
//! does not have to read and hash the whole payload again.
//!
//! The record lies next to the payload directory and holds the size and the
//! modification time of every file. A file that changed since is checked
//! again piece by piece, so a stale record can only cost time.

use std::{
    io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use sha1::{Digest, Sha1};

use crate::{metainfo::Info, storage::Storage, wire::Bits};

const MAGIC: &[u8] = b"lichtsaal-resume-1\n";

/// Where the record of the torrent stored in `dir` lives: `<dir>.resume`.
pub fn record_path(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(".resume");
    PathBuf::from(name)
}

type Stamp = Option<(u64, u128)>;

fn stamp(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path).ok().filter(|metadata| metadata.is_file())?;
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((metadata.len(), modified.as_nanos()))
}

fn seal(body: Vec<u8>) -> Vec<u8> {
    let digest = Sha1::digest(&body);
    let mut sealed = body;
    sealed.extend_from_slice(&digest);
    sealed
}

/// Writes the record. `have` must have been taken before this call: every
/// piece in it is on disk, and anything written later changes a file time.
pub(crate) fn save(dir: &Path, info_hash: &[u8; 20], storage: &Storage, have: &Bits) -> io::Result<()> {
    storage.sync()?;
    let mut body = [MAGIC, info_hash].concat();
    let paths = storage.paths();
    body.extend((paths.len() as u32).to_be_bytes());
    for path in paths {
        let (length, modified) = stamp(path).unwrap_or((u64::MAX, 0));
        body.extend(length.to_be_bytes());
        body.extend(modified.to_be_bytes());
    }
    body.extend(have.wire());
    let path = record_path(dir);
    let temporary = path.with_extension("resume.tmp");
    std::fs::write(&temporary, seal(body))?;
    std::fs::rename(&temporary, &path)
}

/// The pieces that are known to be on disk: verified before, and in files
/// nobody touched since. Empty when there is no usable record.
pub(crate) fn load(dir: &Path, info_hash: &[u8; 20], storage: &Storage, info: &Info) -> Bits {
    let pieces = info.num_pieces() as usize;
    read(dir, info_hash, storage, info).unwrap_or_else(|| Bits::new(pieces))
}

fn read(dir: &Path, info_hash: &[u8; 20], storage: &Storage, info: &Info) -> Option<Bits> {
    let sealed = std::fs::read(record_path(dir)).ok()?;
    let (body, digest) = sealed.split_at(sealed.len().checked_sub(20)?);
    if Sha1::digest(body).as_slice() != digest {
        return None;
    }
    let rest = body.strip_prefix(MAGIC)?.strip_prefix(info_hash.as_slice())?;
    let (count, mut rest) = rest.split_at_checked(4)?;
    let paths = storage.paths();
    if u32::from_be_bytes(count.try_into().ok()?) as usize != paths.len() {
        return None;
    }
    let mut unchanged = Vec::with_capacity(paths.len());
    for path in paths {
        let (record, tail) = rest.split_at_checked(24)?;
        rest = tail;
        let length = u64::from_be_bytes(record[..8].try_into().ok()?);
        let modified = u128::from_be_bytes(record[8..].try_into().ok()?);
        unchanged.push(stamp(path) == Some((length, modified)));
    }
    let pieces = info.num_pieces() as usize;
    if rest.len() != pieces.div_ceil(8) {
        return None;
    }
    let mut bits = Bits::from_wire(rest, pieces);
    for (file, unchanged) in info.files.iter().zip(unchanged) {
        if !unchanged
            && !file.padding
            && let Some((first, last)) = info.file_pieces(file)
        {
            for piece in first..=last {
                bits.set(piece as usize, false);
            }
        }
    }
    Some(bits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metainfo;

    #[test]
    fn only_untouched_files_are_trusted() {
        let root = tempfile::tempdir().unwrap();
        let (first, second) = (vec![1u8; 100_000], vec![2u8; 100_000]);
        let bytes = metainfo::tests::build("Show", 16 * 1024, &[("a.mkv", &first), ("b.mkv", &second)], None);
        let meta = metainfo::parse_torrent(&bytes).unwrap();
        let dir = root.path().join("hash");
        let storage = Storage::new(&dir, &meta.info);
        storage.write_at(0, &[first, second].concat()).unwrap();
        let pieces = meta.info.num_pieces() as usize;
        assert_eq!(load(&dir, &meta.info_hash, &storage, &meta.info).count(), 0, "nothing is known without a record");

        let mut have = Bits::new(pieces);
        (0..pieces).for_each(|piece| have.set(piece, true));
        have.set(1, false);
        save(&dir, &meta.info_hash, &storage, &have).unwrap();
        let loaded = load(&dir, &meta.info_hash, &storage, &meta.info);
        assert_eq!(loaded.count(), pieces - 1);
        assert!(!loaded.get(1));

        let touched = dir.join("Show/b.mkv");
        let file = std::fs::OpenOptions::new().write(true).open(touched).unwrap();
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
        let loaded = load(&dir, &meta.info_hash, &storage, &meta.info);
        assert!(loaded.get(0) && !loaded.get(pieces - 1), "a changed file must be checked again");

        let mut damaged = std::fs::read(record_path(&dir)).unwrap();
        damaged[60] ^= 1;
        std::fs::write(record_path(&dir), damaged).unwrap();
        assert_eq!(load(&dir, &meta.info_hash, &storage, &meta.info).count(), 0);
    }
}
