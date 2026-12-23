use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(windows)]
use std::io::{Read, Seek, SeekFrom, Write};

use parking_lot::Mutex;
use sha1::{Digest, Sha1};

use crate::metainfo::Info;

/// Maps the torrent's contiguous byte space onto files below one directory.
/// Files are created lazily and stay sparse, so pieces that straddle an
/// unwanted file cost only the bytes actually written.
pub struct Storage {
    files: Vec<Slot>,
}

struct Slot {
    path: PathBuf,
    offset: u64,
    length: u64,
    padding: bool,
    handle: Mutex<Option<Arc<File>>>,
    // Windows synchronous handles share a cursor. Serialize seek plus I/O per
    // file while keeping Unix pread/pwrite and independent files concurrent.
    #[cfg(windows)]
    cursor: Mutex<()>,
}

impl Storage {
    pub fn new(root: &Path, info: &Info) -> Self {
        let files = info
            .files
            .iter()
            .map(|file| Slot {
                // Paths were validated component by component when the metadata was parsed.
                path: file.path.split('/').fold(root.to_path_buf(), |path, part| path.join(part)),
                offset: file.offset,
                length: file.length,
                padding: file.padding,
                handle: Mutex::new(None),
                #[cfg(windows)]
                cursor: Mutex::new(()),
            })
            .collect();
        Self { files }
    }

    fn open(slot: &Slot, create: bool) -> io::Result<Arc<File>> {
        let mut guard = slot.handle.lock();
        if let Some(file) = guard.as_ref() {
            return Ok(file.clone());
        }
        if create && let Some(parent) = slot.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = Arc::new(OpenOptions::new().read(true).write(create).create(create).truncate(false).open(&slot.path)?);
        if create && let Err(error) = platform::allow_sparse(&file) {
            // Not every filesystem can; the file is then filled with zeros up to the first write.
            tracing::debug!(%error, "file cannot be sparse");
        }
        if create {
            *guard = Some(file.clone());
        }
        Ok(file)
    }

    fn segments(&self, offset: u64, len: usize) -> impl Iterator<Item = (&Slot, u64, usize, usize)> {
        let end = offset + len as u64;
        self.files.iter().filter_map(move |slot| {
            let start = offset.max(slot.offset);
            let stop = end.min(slot.offset + slot.length);
            (start < stop).then(|| (slot, start - slot.offset, (start - offset) as usize, (stop - start) as usize))
        })
    }

    pub fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        for (slot, file_offset, at, len) in self.segments(offset, data.len()) {
            if slot.padding {
                continue;
            }
            let file = Self::open(slot, true)?;
            #[cfg(unix)]
            file.write_all_at(&data[at..at + len], file_offset)?;
            #[cfg(windows)]
            {
                let _guard = slot.cursor.lock();
                let mut handle = file.as_ref();
                handle.seek(SeekFrom::Start(file_offset))?;
                handle.write_all(&data[at..at + len])?;
            }
        }
        Ok(())
    }

    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        for (slot, file_offset, at, len) in self.segments(offset, buf.len()) {
            if slot.padding {
                buf[at..at + len].fill(0);
                continue;
            }
            let file = Self::open(slot, false)?;
            #[cfg(unix)]
            file.read_exact_at(&mut buf[at..at + len], file_offset)?;
            #[cfg(windows)]
            {
                let _guard = slot.cursor.lock();
                let mut handle = file.as_ref();
                handle.seek(SeekFrom::Start(file_offset))?;
                handle.read_exact(&mut buf[at..at + len])?;
            }
        }
        Ok(())
    }

    /// Where every file lies, in metainfo order.
    pub fn paths(&self) -> Vec<&Path> {
        self.files.iter().map(|slot| slot.path.as_path()).collect()
    }

    /// Flushes everything written so far to the disk itself.
    pub fn sync(&self) -> io::Result<()> {
        for slot in &self.files {
            let file = slot.handle.lock().clone();
            if let Some(file) = file {
                file.sync_all()?;
            }
        }
        Ok(())
    }

    /// True when the piece on disk matches its hash. Missing or short files
    /// simply count as "not there".
    pub fn verify_piece(&self, info: &Info, index: u32) -> bool {
        let mut buf = vec![0u8; info.piece_len(index) as usize];
        if self.read_at(index as u64 * info.piece_length, &mut buf).is_err() {
            return false;
        }
        <[u8; 20]>::from(Sha1::digest(&buf)) == info.pieces[index as usize]
    }
}
