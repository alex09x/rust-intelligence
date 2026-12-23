/*
 * rust-intelligence — Ultra-fast, zero-memory code intelligence for Rust
 * Copyright (c) 2026 Alexander Panasenko
 *
 * Contact: alex@prod.codes
 * Author: https://prod.codes/about/
 * Project: https://github.com/alex09x/rust-intelligence
 * SPDX-License-Identifier: MIT OR Apache-2.0
 */

//! A directory as another one is. A file that has its text already is left as it is, and one that changes is written beside
//! and moved in: an editor may be reading it.

use super::moved_path::MovedPath;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::Path;
use std::{fs, io};

/// The longest file read to compare it and to look for the old path in it; a longer one is copied.
const READ_LIMIT: u64 = 64 << 20;

/// Makes `to` hold what `from` does, with the path `moved` tells in the texts that name it.
pub(super) fn mirror(from: &Path, to: &Path, moved: &MovedPath) -> io::Result<()> {
    mirror_within(from, to, moved, &from.canonicalize()?, to)
}

/// `from` is a directory of `root`, and `to` its place in `new_root`.
fn mirror_within(from: &Path, to: &Path, moved: &MovedPath, root: &Path, new_root: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok_and(|there| !there.is_dir()) {
        remove(to)?;
    }
    fs::create_dir_all(to)?;
    let mut names: HashSet<OsString> = HashSet::new();
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (source, place) = (entry.path(), to.join(entry.file_name()));
        // Of what a link leads to; none of one that leads nowhere.
        let Ok(what) = fs::metadata(&source) else { continue };
        if what.is_file() {
            copy(&source, &place, what.len(), moved)?;
        } else if !what.is_dir() {
            continue;
        } else if entry.file_type()?.is_symlink() {
            // Not gone into: it may lead to a directory above.
            let target = source.canonicalize()?;
            link_directory(&target.strip_prefix(root).map_or(target.clone(), |inside| new_root.join(inside)), &place)?;
        } else {
            mirror_within(&source, &place, moved, root, new_root)?;
        }
        names.insert(entry.file_name());
    }
    for entry in fs::read_dir(to)? {
        let entry = entry?;
        if !names.contains(&entry.file_name()) {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

fn copy(source: &Path, place: &Path, len: u64, moved: &MovedPath) -> io::Result<()> {
    let there = fs::symlink_metadata(place).ok();
    if there.as_ref().is_some_and(|there| !there.is_file()) {
        remove(place)?;
    }
    let beside = place.with_file_name(format!(".ridx-{}-{}", std::process::id(), place.file_name().unwrap_or_default().to_string_lossy()));
    if len <= READ_LIMIT {
        let content = fs::read(source)?;
        let text = std::str::from_utf8(&content).ok().and_then(|text| moved.replaced(text));
        let wanted = text.as_deref().map_or(content.as_slice(), str::as_bytes);
        if there.is_some_and(|there| there.is_file() && there.len() == wanted.len() as u64) && fs::read(place)? == wanted {
            return Ok(());
        }
        if text.is_some() {
            fs::write(&beside, wanted)?;
            // As a copy has them: a script can be run.
            #[cfg(unix)]
            fs::set_permissions(&beside, fs::metadata(source)?.permissions())?;
            return fs::rename(&beside, place);
        }
    }
    fs::copy(source, &beside)?;
    // Windows neither replaces nor deletes a file that is read-only.
    #[cfg(windows)]
    {
        let mut permissions = fs::metadata(&beside)?.permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&beside, permissions)?;
    }
    fs::rename(&beside, place)
}

/// Makes `place` a link to the directory `target`. Windows lets only some users make one: the mirror fails for the others.
fn link_directory(target: &Path, place: &Path) -> io::Result<()> {
    if fs::read_link(place).is_ok_and(|there| there == target) {
        return Ok(());
    }
    if fs::symlink_metadata(place).is_ok() {
        remove(place)?;
    }
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(target, place);
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(target, place);
    made
}

fn remove(path: &Path) -> io::Result<()> {
    let there = fs::symlink_metadata(path)?;
    // Windows removes a link to a directory as it does an empty directory.
    #[cfg(windows)]
    if std::os::windows::fs::FileTypeExt::is_symlink_dir(&there.file_type()) {
        return fs::remove_dir(path);
    }
    if there.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Dirs(PathBuf);

    impl Dirs {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("ridx_mirror_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("old/sub")).unwrap();
            Self(dir)
        }

        fn mirror(&self) {
            let (from, to) = (self.0.join("old"), self.0.join("new"));
            mirror(&from, &to, &MovedPath::new(&from, &to)).unwrap();
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_a_mirror_has_the_files_of_the_directory_and_no_others() {
        let dirs = Dirs::new("files");
        let (old, new) = (dirs.0.join("old"), dirs.0.join("new"));
        fs::write(old.join("made.rs"), format!("include!(r\"{}\");\n", old.join("sub/more.rs").display())).unwrap();
        fs::write(old.join("sub/more.rs"), "fn more() {}\n").unwrap();
        fs::write(old.join("table.bin"), [0xff, 0]).unwrap();
        dirs.mirror();
        assert_eq!(fs::read_to_string(new.join("made.rs")).unwrap(), format!("include!(r\"{}\");\n", new.join("sub/more.rs").display()));
        assert_eq!(fs::read_to_string(new.join("sub/more.rs")).unwrap(), "fn more() {}\n");
        assert_eq!(fs::read(new.join("table.bin")).unwrap(), [0xff, 0]);

        // Once more, with a file changed, one gone, a directory in the place of a file and a file in that of a directory.
        let written = |file: &str| fs::metadata(new.join(file)).unwrap().modified().unwrap();
        let before = (written("made.rs"), written("table.bin"));
        fs::remove_dir_all(old.join("sub")).unwrap();
        fs::write(old.join("sub"), "a file now").unwrap();
        fs::write(old.join("table.bin"), [0xff, 1]).unwrap();
        fs::write(new.join("other"), "not of the build").unwrap();
        fs::write(new.join("dir"), "a file before").unwrap();
        fs::create_dir(old.join("dir")).unwrap();
        fs::write(old.join("dir/x"), "x").unwrap();
        dirs.mirror();
        assert_eq!(written("made.rs"), before.0, "the same text is not written again");
        assert_eq!(fs::read(new.join("table.bin")).unwrap(), [0xff, 1]);
        assert_eq!(fs::read_to_string(new.join("sub")).unwrap(), "a file now");
        assert_eq!(fs::read_to_string(new.join("dir/x")).unwrap(), "x");
        let mut names: Vec<String> = fs::read_dir(&new).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["dir", "made.rs", "sub", "table.bin"]);
    }

    #[cfg(unix)]
    #[test]
    fn test_a_script_can_be_run_in_the_mirror() {
        use std::os::unix::fs::PermissionsExt;
        let dirs = Dirs::new("modes");
        let (old, new) = (dirs.0.join("old"), dirs.0.join("new"));
        // The text of the first has the directory, which moves.
        for (script, text) in [("moved.sh", format!("cd {}\n", old.join("sub").display())), ("same.sh", "true\n".to_string())] {
            fs::write(old.join(script), text).unwrap();
            fs::set_permissions(old.join(script), fs::Permissions::from_mode(0o755)).unwrap();
        }
        dirs.mirror();
        for script in ["moved.sh", "same.sh"] {
            assert_eq!(fs::metadata(new.join(script)).unwrap().permissions().mode() & 0o777, 0o755, "{script}");
        }
        assert_eq!(fs::read_to_string(new.join("moved.sh")).unwrap(), format!("cd {}\n", new.join("sub").display()));
    }

    #[cfg(unix)]
    #[test]
    fn test_a_link_leads_to_the_same_in_the_mirror() {
        use std::os::unix::fs::symlink;
        let dirs = Dirs::new("links");
        let (old, new) = (dirs.0.join("old"), dirs.0.join("new"));
        fs::create_dir(dirs.0.join("elsewhere")).unwrap();
        fs::write(old.join("sub/a.rs"), "a").unwrap();
        symlink(old.join("sub/a.rs"), old.join("file.rs")).unwrap();
        symlink("sub", old.join("inside")).unwrap();
        symlink("../elsewhere", old.join("outside")).unwrap();
        symlink("..", old.join("sub/above")).unwrap();
        symlink("nowhere", old.join("dangling")).unwrap();
        for _ in 0..2 {
            dirs.mirror();
            assert!(fs::symlink_metadata(new.join("file.rs")).unwrap().is_file(), "the file itself: its place goes");
            assert_eq!(fs::read_link(new.join("inside")).unwrap(), new.join("sub"));
            assert_eq!(fs::read_link(new.join("sub/above")).unwrap(), new.join(""));
            assert_eq!(new.join("outside").canonicalize().unwrap(), dirs.0.join("elsewhere").canonicalize().unwrap());
            assert!(fs::symlink_metadata(new.join("dangling")).is_err());
        }
    }

    /// On Windows a mirror left out the links to directories, and a crate that includes a file through one did not compile.
    #[test]
    fn test_a_linked_directory_is_in_the_mirror_until_something_else_is_there() {
        let dirs = Dirs::new("linked");
        let (old, new) = (dirs.0.join("old"), dirs.0.join("new"));
        #[cfg(not(windows))]
        use std::os::unix::fs::symlink as link;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir as link;
        fs::create_dir(dirs.0.join("elsewhere")).unwrap();
        fs::write(dirs.0.join("elsewhere/b.rs"), "b").unwrap();
        fs::write(old.join("sub/a.rs"), "a").unwrap();
        let made = link(dirs.0.join("elsewhere"), old.join("outside"));
        // Making a link takes a right on Windows that not every user has.
        if cfg!(windows) && made.is_err() {
            return;
        }
        made.unwrap();
        link(old.join("sub"), old.join("inside")).unwrap();
        for _ in 0..2 {
            dirs.mirror();
            assert_eq!(fs::read_to_string(new.join("outside/b.rs")).unwrap(), "b");
            assert_eq!(new.join("inside").canonicalize().unwrap(), new.join("sub").canonicalize().unwrap());
        }

        for name in ["inside", "outside"] {
            remove(&old.join(name)).unwrap();
        }
        fs::create_dir(old.join("inside")).unwrap();
        fs::write(old.join("outside"), "a file now").unwrap();
        dirs.mirror();
        assert_eq!(fs::read_dir(new.join("inside")).unwrap().count(), 0);
        assert_eq!(fs::read_to_string(new.join("outside")).unwrap(), "a file now");
        assert_eq!(fs::read_to_string(dirs.0.join("elsewhere/b.rs")).unwrap(), "b", "what the link led to is not touched");
        assert_eq!(fs::read_to_string(new.join("sub/a.rs")).unwrap(), "a");
    }
}
