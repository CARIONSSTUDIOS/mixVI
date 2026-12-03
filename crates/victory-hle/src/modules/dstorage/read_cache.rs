//! Optional SSD copies of observed DirectStorage archive ranges.

use std::fs::File;
use std::io::Read;
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

const BLOCK: u64 = 64 * 1024;
const INDEX_LIMIT: u64 = 1 << 20;

pub(super) struct ReadCache {
    source_path: String,
    source_len: u64,
    source_modified: u64,
    pages: Vec<u64>,
    data: File,
}

impl ReadCache {
    pub(super) fn for_source(path: &str, source: &File) -> Option<&'static Self> {
        static CACHE: OnceLock<Option<ReadCache>> = OnceLock::new();
        let cache = CACHE
            .get_or_init(|| {
                let dir = std::env::var_os("VICTORY_DSTORAGE_READ_CACHE")?;
                Self::load(Path::new(&dir))
            })
            .as_ref()?;
        if !cache.source_path.eq_ignore_ascii_case(path) {
            return None;
        }
        if !cache.matches_source(source) {
            tracing::warn!(%path, "dstorage: read cache identity mismatch");
            return None;
        }
        tracing::info!(%path, pages = cache.pages.len(), "dstorage: SSD read cache active");
        Some(cache)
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

    /// A hit covers the entire request, including any crossed page boundary.
    /// A missing page prevents reading unrelated bytes from the next packed page.
    pub(super) fn range(&self, offset: u64, len: usize) -> Option<(&File, u64)> {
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
