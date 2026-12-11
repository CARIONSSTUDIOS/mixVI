//! Optional SSD copies of observed DirectStorage archive ranges.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::windows::fs::FileExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;
use windows_sys::Win32::Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, ReOpenFile};

use super::{read_file, worker_handles};

const BLOCK: u64 = 64 * 1024;
const INDEX_LIMIT: u64 = 1 << 20;

pub(super) struct ReadCache {
    source_path: String,
    source_len: u64,
    source_modified: u64,
    pages: Vec<u64>,
    data: File,
    workers: Option<worker_handles::FileHandles>,
}

impl ReadCache {
    pub(super) fn for_source(path: &str, source: &File) -> Option<&'static Self> {
        static CACHES: OnceLock<Option<HashMap<String, ReadCache>>> = OnceLock::new();
        let cache = CACHES
            .get_or_init(|| {
                let dir = std::env::var_os("MIX_DSTORAGE_READ_CACHE")?;
                Some(Self::load_set(Path::new(&dir)))
            })
            .as_ref()?
            .get(&path.to_ascii_lowercase())?;
        if !cache.matches_source(source) {
            tracing::warn!(%path, "dstorage: read cache identity mismatch");
            return None;
        }
        tracing::info!(%path, pages = cache.pages.len(), "dstorage: SSD read cache active");
        Some(cache)
    }

    /// A single cache directory or a directory containing separate caches.
    fn load_set(dir: &Path) -> HashMap<String, Self> {
        if let Some(cache) = Self::load(dir) {
            return HashMap::from([(cache.source_path.to_ascii_lowercase(), cache)]);
        }
        let Ok(entries) = dir.read_dir() else { return HashMap::new() };
        let mut paths: Vec<_> = entries.filter_map(Result::ok).map(|entry| entry.path()).collect();
        paths.sort_unstable();
        let mut caches = HashMap::new();
        for cache in paths.iter().filter_map(|path| Self::load(path)) {
            let source = cache.source_path.to_ascii_lowercase();
            caches.entry(source).or_insert(cache);
        }
        caches
    }

    fn load(dir: &Path) -> Option<Self> {
        let mut index = String::new();
        File::open(dir.join("index.txt"))
            .ok()?
            .take(INDEX_LIMIT + 1)
            .read_to_string(&mut index)
            .ok()?;
        if index.len() as u64 > INDEX_LIMIT {
            return None;
        }
        let mut lines = index.lines();
        if lines.next()? != "VICTORY-DSTORAGE-READ-CACHE-1" {
            return None;
        }
        let source_path = lines.next()?.to_owned();
        let source_len: u64 = lines.next()?.parse().ok()?;
        let source_modified = lines.next()?.parse().ok()?;
        let pages: Vec<u64> = lines.map(str::parse).collect::<Result<_, _>>().ok()?;
        if pages.first() != Some(&0)
            || *pages.last()? >= source_len.div_ceil(BLOCK)
            || pages.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return None;
        }
        let data = File::open(dir.join("pages.dat")).ok()?;
        if data.metadata().ok()?.len() != (pages.len() as u64) * BLOCK {
            return None;
        }
        Some(Self {
            source_path,
            source_len,
            source_modified,
            pages,
            data,
            workers: worker_handles::on().then(worker_handles::FileHandles::default),
        })
    }

    fn matches_source(&self, source: &File) -> bool {
        let Ok(metadata) = source.metadata() else {
            return false;
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        if metadata.len() != self.source_len
            || modified.map(|time| time.as_secs()) != Some(self.source_modified)
        {
            return false;
        }
        let len = self.source_len.min(BLOCK) as usize;
        let mut original = vec![0; len];
        let mut copied = vec![0; len];
        source.seek_read(&mut original, 0).ok() == Some(len)
            && self.data.seek_read(&mut copied, 0).ok() == Some(len)
            && original == copied
    }

    pub(super) fn read(&self, offset: u64, out: &mut [u8]) -> bool {
        let Some((original, offset)) = self.range(offset, out.len()) else {
            return false;
        };
        let worker = self.workers.as_ref().and_then(|workers| workers.get_or_open(|| self.open_reader()));
        let file = worker.as_deref().unwrap_or(original);
        let mut done = 0;
        read_file(file, offset, out, &mut done).is_ok()
    }

    fn open_reader(&self) -> Option<File> {
        // Reopen the verified object itself. A replaced file at the same path
        // must not supply pages for the original cache index.
        // SAFETY: data owns the original live handle. On success ReOpenFile
        // returns a separate handle that will be owned by the returned File.
        unsafe {
            let handle = ReOpenFile(
                self.data.as_raw_handle(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                0,
            );
            (handle != INVALID_HANDLE_VALUE).then(|| File::from_raw_handle(handle))
        }
    }

    /// A hit covers the entire request, including any crossed page boundary.
    /// A missing page prevents reading unrelated bytes from the next packed page.
    fn range(&self, offset: u64, len: usize) -> Option<(&File, u64)> {
        let end = offset.checked_add(len as u64)?;
        if len == 0 || end > self.source_len {
            return None;
        }
        let first = offset / BLOCK;
        let last = (end - 1) / BLOCK;
        let slot = self.pages.binary_search(&first).ok()?;
        if self.pages.get(slot.checked_add((last - first) as usize)?) != Some(&last) {
            return None;
        }
        Some((&self.data, (slot as u64) * BLOCK + offset % BLOCK))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn read_cache_set_selects_each_archive_independently() {
        let dir = tempfile::tempdir().unwrap();
        for (name, source, byte) in [("first", "G:\\FIRST.RPF", 1), ("second", "G:\\second.rpf", 2)] {
            let cache = dir.path().join(name);
            std::fs::create_dir(&cache).unwrap();
            std::fs::write(cache.join("index.txt"), format!("VICTORY-DSTORAGE-READ-CACHE-1\n{source}\n{BLOCK}\n0\n0\n")).unwrap();
            std::fs::write(cache.join("pages.dat"), vec![byte; BLOCK as usize]).unwrap();
        }
        std::fs::create_dir(dir.path().join("incomplete")).unwrap();

        let caches = ReadCache::load_set(dir.path());
        assert_eq!(caches.len(), 2);
        for (source, expected) in [("g:\\first.rpf", 1), ("g:\\second.rpf", 2)] {
            let (file, offset) = caches[source].range(42, 1).unwrap();
            let mut byte = [0];
            assert_eq!(file.seek_read(&mut byte, offset).unwrap(), 1);
            assert_eq!(byte, [expected]);
        }
        let single = ReadCache::load_set(&dir.path().join("first"));
        assert_eq!(single.len(), 1);
        assert!(single.contains_key("g:\\first.rpf"));
    }

    #[test]
    fn each_worker_reopens_the_same_cache_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages.dat");
        std::fs::write(&path, vec![42; BLOCK as usize]).unwrap();
        let cache = ReadCache {
            source_path: String::new(),
            source_len: BLOCK,
            source_modified: 0,
            pages: vec![0],
            data: File::open(path).unwrap(),
            workers: Some(worker_handles::FileHandles::default()),
        };
        std::thread::scope(|scope| {
            let read = || {
                let mut byte = [0];
                assert!(cache.read(128, &mut byte));
                assert_eq!(byte, [42]);
                let original = cache.data.as_raw_handle();
                let reader = cache.workers.as_ref().unwrap().get_or_open(|| cache.open_reader()).unwrap();
                assert_ne!(original, reader.as_raw_handle());
                reader.as_raw_handle() as usize
            };
            let first = scope.spawn(read);
            let second = scope.spawn(read);
            assert_ne!(first.join().unwrap(), second.join().unwrap());
        });
    }

    #[test]
    fn read_cache_uses_only_complete_ranges_of_the_matching_source() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = tempfile::tempfile().unwrap();
        source.write_all(&vec![5; BLOCK as usize]).unwrap();
        source.write_all(&vec![6; BLOCK as usize]).unwrap();
        source.write_all(&vec![0; BLOCK as usize]).unwrap();
        source.write_all(&vec![7; (BLOCK - 10) as usize]).unwrap();
        let modified = source
            .metadata()
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        std::fs::write(
            dir.path().join("index.txt"),
            format!(
                "VICTORY-DSTORAGE-READ-CACHE-1\nG:\\archive.rpf\n{}\n{modified}\n0\n1\n3\n",
                BLOCK * 4 - 10
            ),
        )
        .unwrap();
        let mut data = File::create(dir.path().join("pages.dat")).unwrap();
        data.write_all(&vec![5; BLOCK as usize]).unwrap();
        data.write_all(&vec![6; BLOCK as usize]).unwrap();
        data.write_all(&vec![7; BLOCK as usize]).unwrap();
        drop(data);
        let cache = ReadCache::load(dir.path()).unwrap();
        assert!(cache.matches_source(&source));
        let (copy, offset) = cache.range(BLOCK - 1, 2).unwrap();
        let mut bytes = [0; 2];
        assert_eq!(copy.seek_read(&mut bytes, offset).unwrap(), 2);
        assert_eq!(bytes, [5, 6]);
        assert!(cache.range(BLOCK * 2 - 1, 2).is_none());
        assert!(cache.range(BLOCK * 4 - 11, 2).is_none());
        assert_eq!(cache.range(BLOCK * 3, 1).unwrap().1, BLOCK * 2);
        source.set_len(BLOCK).unwrap();
        assert!(!cache.matches_source(&source));
    }
}
