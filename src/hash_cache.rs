//! Content hashes of files a scan already read (`content-hashes.tsv` in the data folder), so
//! the next scan doesn't read them again.
//!
//! A scan hashes whole every file that is new here and has the size of a processed one
//! ([`crate::engine`]'s check by content); most of them match nothing and are still waiting at
//! the next scan. A line is `<key>\t<hash>`, where the key digests the path, the size and the
//! modification time: a file that changed has another key and is read again. No path is stored.
//!
//! What a wrong entry could do is bounded: a hash only decides whether a file counts as
//! processed already. No file is ever changed, replaced or removed because of it.

use crate::history::{self, ContentHash};
use blake2::digest::consts::U16;
use blake2::{Blake2b, Digest};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

type Key = [u8; 16];

/// A file changed this recently is not remembered: a second change could leave the same size
/// and time (FAT keeps times to 2 seconds).
const SETTLED: Duration = Duration::from_secs(5);
/// Above this many entries (about 6 MB), only those the last scan used are kept.
const MOST_ENTRIES: usize = 100_000;

struct Entry {
    hash: ContentHash,
    used: bool,
}

pub struct HashCache {
    path: PathBuf,
    entries: Mutex<HashMap<Key, Entry>>,
    /// Entries read from the file.
    loaded: usize,
}

/// `None` when the file can't be seen, or has no usable time.
fn key(file: &Path) -> Option<(Key, SystemTime)> {
    let meta = std::fs::metadata(file).ok()?;
    let modified = meta.modified().ok()?;
    let since = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let mut h = Blake2b::<U16>::new();
    h.update(file.as_os_str().as_encoded_bytes());
    h.update([0]);
    h.update(meta.len().to_le_bytes());
    h.update(since.as_nanos().to_le_bytes());
    Some((h.finalize().into(), modified))
}

fn parse_line(line: &str) -> Option<(Key, ContentHash)> {
    let (key, hash) = line.split_once('\t')?;
    Some((history::parse_hex(key)?, history::parse_hex(hash)?))
}

impl HashCache {
    /// Reads the cache of `data_dir`. One that is missing or can't be read is an empty one:
    /// the files are only read again.
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("content-hashes.tsv");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let entries: HashMap<Key, Entry> = text
            .lines()
            .filter_map(parse_line)
            .map(|(key, hash)| (key, Entry { hash, used: false }))
            .collect();
        Self {
            path,
            loaded: entries.len(),
            entries: Mutex::new(entries),
        }
    }

    /// The content hash of `file`: remembered if it hasn't changed since, else read now.
    pub fn hash_file(&self, file: &Path) -> std::io::Result<ContentHash> {
        let before = key(file);
        if let Some((key, _)) = before {
            let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = entries.get_mut(&key) {
                entry.used = true;
                return Ok(entry.hash);
            }
        }
        let hash = history::hash_file(file)?;
        if let Some((k, modified)) = before {
            // Not one that changed while it was read, or may change again unseen.
            let settled = modified.elapsed().is_ok_and(|age| age >= SETTLED);
            if settled && key(file).is_some_and(|(after, _)| after == k) {
                self.entries
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(k, Entry { hash, used: true });
            }
        }
        Ok(hash)
    }

    /// Writes the cache if the scan added to it.
    pub fn save(self) -> std::io::Result<()> {
        let mut entries = self
            .entries
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        if entries.len() == self.loaded {
            return Ok(());
        }
        if entries.len() > MOST_ENTRIES {
            entries.retain(|_, e| e.used);
        }
        let mut text = String::with_capacity(entries.len() * 66);
        for (key, entry) in &entries {
            text.push_str(&hex::encode(key));
            text.push('\t');
            text.push_str(&hex::encode(entry.hash));
            text.push('\n');
        }
        history::write_atomically(&self.path, text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    fn set_time(file: &Path, time: SystemTime) {
        let f = File::options().write(true).open(file).unwrap();
        f.set_modified(time).unwrap();
    }

    /// A line edited or cut short is dropped, or read as what it says.
    #[test]
    fn fuzz_content_hash_line() {
        let seeds = ["00112233445566778899aabbccddeeff\tffeeddccbbaa99887766554433221100"];
        crate::fuzz::run_text("content_hash_line", &seeds, 128, |t| {
            if let Some((key, hash)) = parse_line(t) {
                let line = format!("{}\t{}", hex::encode(key), hex::encode(hash));
                assert_eq!(line, t.to_ascii_lowercase());
            }
        });
    }

    /// A remembered hash is used only for the very file it was read from: another size or time,
    /// or another path, is read again.
    #[test]
    fn only_an_unchanged_file_is_not_read_again() {
        let dir = std::env::temp_dir().join(format!("mo-hashcache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.png");
        let old = SystemTime::now() - Duration::from_secs(3600);
        let write = |data: &[u8], time: SystemTime| {
            std::fs::write(&file, data).unwrap();
            set_time(&file, time);
        };
        let direct = |f: &Path| history::hash_file(f).unwrap();
        write(b"first", old);
        let first = direct(&file);
        let cache = HashCache::load(&dir);
        assert_eq!(cache.hash_file(&file).unwrap(), first);
        cache.save().unwrap();

        // Same size and time, other bytes: the remembered hash shows that it was not read.
        write(b"other", old);
        let cache = HashCache::load(&dir);
        assert_eq!(cache.hash_file(&file).unwrap(), first);
        // Any visible change, and it is.
        write(b"other", old + Duration::from_secs(1));
        assert_eq!(cache.hash_file(&file).unwrap(), direct(&file));
        write(b"longer", old);
        assert_eq!(cache.hash_file(&file).unwrap(), direct(&file));
        let moved = dir.join("b.png");
        std::fs::write(&moved, b"moved").unwrap();
        set_time(&moved, old);
        assert_eq!(cache.hash_file(&moved).unwrap(), direct(&moved));
        assert!(cache.hash_file(&dir.join("gone.png")).is_err());
        cache.save().unwrap();
        assert_eq!(HashCache::load(&dir).loaded, 4);

        // A file changed a moment ago may change again without a visible difference.
        write(b"fresh", SystemTime::now());
        let cache = HashCache::load(&dir);
        cache.hash_file(&file).unwrap();
        cache.save().unwrap();
        assert_eq!(HashCache::load(&dir).loaded, 4);

        // Damaged lines are left out.
        std::fs::write(dir.join("content-hashes.tsv"), b"\x00\nzz\tzz\n00\t11\n").unwrap();
        assert_eq!(HashCache::load(&dir).loaded, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
