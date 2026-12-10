//! mac: the folders of the translators before this one (`from macbox-gdk
//! b6bbb2f`). A translator's translations are kept in a folder named by the
//! start of its build (`crate::shader_cache::build`), 16 lowercase hex
//! digits under the cache root, and a build that changes starts a folder of
//! its own and translates every shader into it again: 3,512 of them, on the
//! Mac that motivated `MIX_SHADER_CACHE_REUSE`. Nothing reads a folder of a
//! build no run reuses, so they are deleted behind the cache's open; the
//! folders this run does read ([`crate::shader_cache`]'s own and those reuse
//! looks in) are kept.

use std::path::Path;

/// Deletes the folders of other translator builds under `root` that `keep`
/// does not name, and returns how many went. Only a translator's own folder
/// (`TRANSLATOR`'s shape) is deleted: what else is under the root is not
/// ours.
pub(crate) fn prune_folders(root: &Path, keep: &[String]) -> usize {
    let mut gone = 0;
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_translator_folder(&name) || keep.contains(&name) {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => gone += 1,
            Err(e) => tracing::warn!(error = %e, folder = %name, "shader cache folder not pruned"),
        }
    }
    gone
}

/// Whether `name` is what a translator's folder is named: the first 16 hex
/// digits of its build key, lowercase.
fn is_translator_folder(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::prune_folders;

    /// The pruning deletes the folders of translators nothing this run reads
    /// comes from, and nothing else: the folder being filled and an earlier
    /// one a reused translation comes from stay, and so does everything under
    /// the root that is not a translator's folder.
    #[test]
    fn earlier_translator_folders_are_pruned_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in [
            "0123456789abcdef", // this build's, being filled
            "fedcba9876543210", // an earlier build's, reused from
            "0011223344556677", // an earlier build's, nothing reads it
            "notes",
            "ABCDEF0123456789", // not a name a translator gives its folder
        ] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        std::fs::write(root.join("a file"), b"not a folder").unwrap();
        let keep = ["0123456789abcdef".to_owned(), "fedcba9876543210".to_owned()];
        assert_eq!(prune_folders(root, &keep), 1);
        let mut left: Vec<String> = std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "0123456789abcdef",
                "ABCDEF0123456789",
                "a file",
                "fedcba9876543210",
                "notes"
            ]
        );
    }
}
