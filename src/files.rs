//! Private local files for what a command captures.
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

pub trait Files {
    /// The real place of something that exists, with links and relative parts
    /// resolved. `None` when nothing is there.
    fn locate(&self, path: &Path) -> Result<Option<PathBuf>>;
    /// Writes a new file. Never replaces one, and leaves none behind when it fails.
    fn create(&self, path: &Path, data: &[u8]) -> Result<()>;
    fn remove(&self, path: &Path) -> Result<()>;
    /// Makes a folder ready, and fails when it already holds something.
    fn prepare_folder(&self, path: &Path) -> Result<()>;
    /// Adds to a file, creating it first when needed.
    fn append(&self, path: &Path, data: &[u8]) -> Result<()>;
}

/// The Git working tree that `path` is in, or would be in once it is made.
pub fn git_tree(files: &dyn Files, path: &Path) -> Result<Option<PathBuf>> {
    let mut nearest = path;
    let real = loop {
        if let Some(real) = files.locate(nearest)? {
            break real;
        }
        // Where `missing/..` leads is not known until `missing` is made.
        nearest = nearest
            .file_name()
            .and_then(|_| nearest.parent())
            .with_context(|| {
                format!(
                    "{} goes through a folder that does not exist. Give a direct path",
                    path.display()
                )
            })?;
    };
    for folder in real.ancestors() {
        if files.locate(&folder.join(".git"))?.is_some() {
            return Ok(Some(folder.into()));
        }
    }
    Ok(None)
}

/// Files and folders that only this user can open.
pub struct PrivateFiles;

impl Files for PrivateFiles {
    fn locate(&self, path: &Path) -> Result<Option<PathBuf>> {
        // The parent of a bare file name is empty and means the current folder.
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        match fs::canonicalize(path) {
            Ok(real) => Ok(Some(real)),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                Ok(None)
            }
            Err(error) => {
                Err(error).with_context(|| format!("could not look at {}", path.display()))
            }
        }
    }

    fn create(&self, path: &Path, data: &[u8]) -> Result<()> {
        let shown = path.display();
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path).map_err(|error| {
            if error.kind() == ErrorKind::AlreadyExists {
                anyhow::anyhow!("{shown} already exists. Choose a new file")
            } else {
                anyhow::Error::new(error).context(format!("could not create {shown}"))
            }
        })?;
        file.write_all(data)
            .or_else(|error| {
                // Half an answer must not pass for a whole one.
                fs::remove_file(path)?;
                Err(error)
            })
            .with_context(|| format!("could not write {shown}"))
    }

    fn remove(&self, path: &Path) -> Result<()> {
        fs::remove_file(path).with_context(|| format!("could not remove {}", path.display()))
    }

    fn prepare_folder(&self, path: &Path) -> Result<()> {
        let shown = path.display();
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(path)
            .with_context(|| format!("could not create {shown}"))?;
        let mut entries = fs::read_dir(path).with_context(|| format!("could not read {shown}"))?;
        ensure!(
            entries.next().is_none(),
            "{shown} is not empty. Choose a new or empty folder"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("could not make {shown} private"))?;
        }
        Ok(())
    }

    fn append(&self, path: &Path, data: &[u8]) -> Result<()> {
        let mut options = fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
            .open(path)
            .and_then(|mut file| file.write_all(data))
            .with_context(|| format!("could not write {}", path.display()))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        collections::{BTreeMap, BTreeSet},
    };

    /// Files in memory. Relative paths start at `/work`, which exists.
    pub struct FakeFiles {
        pub files: RefCell<BTreeMap<PathBuf, Vec<u8>>>,
        pub folders: RefCell<BTreeSet<PathBuf>>,
        /// Symbolic links to folders.
        pub links: RefCell<BTreeMap<PathBuf, PathBuf>>,
    }

    impl Default for FakeFiles {
        fn default() -> Self {
            Self {
                files: RefCell::default(),
                folders: RefCell::new(["/", "/work"].map(PathBuf::from).into()),
                links: RefCell::default(),
            }
        }
    }

    impl FakeFiles {
        fn real(&self, path: &Path) -> PathBuf {
            let path: PathBuf = Path::new("/work").join(path).components().collect();
            self.links
                .borrow()
                .iter()
                .find_map(|(link, target)| Some(target.join(path.strip_prefix(link).ok()?)))
                .unwrap_or(path)
        }

        fn exists(&self, real: &Path) -> bool {
            self.files.borrow().contains_key(real) || self.folders.borrow().contains(real)
        }

        pub fn add_folder(&self, path: &str) {
            self.folders.borrow_mut().insert(path.into());
        }

        pub fn text(&self, path: &str) -> String {
            let files = self.files.borrow();
            let data = files
                .get(&self.real(Path::new(path)))
                .unwrap_or_else(|| panic!("no file {path}"));
            String::from_utf8(data.clone()).unwrap()
        }
    }

    impl Files for FakeFiles {
        fn locate(&self, path: &Path) -> Result<Option<PathBuf>> {
            let real = self.real(path);
            Ok(self.exists(&real).then_some(real))
        }

        fn create(&self, path: &Path, data: &[u8]) -> Result<()> {
            let real = self.real(path);
            ensure!(!self.exists(&real), "already exists");
            ensure!(
                self.folders.borrow().contains(real.parent().unwrap()),
                "no such folder"
            );
            self.files.borrow_mut().insert(real, data.into());
            Ok(())
        }

        fn remove(&self, path: &Path) -> Result<()> {
            let removed = self.files.borrow_mut().remove(&self.real(path));
            removed.map(drop).context("no such file")
        }

        fn prepare_folder(&self, path: &Path) -> Result<()> {
            let real = self.real(path);
            ensure!(
                !self
                    .files
                    .borrow()
                    .keys()
                    .any(|file| file.starts_with(&real)),
                "not empty"
            );
            self.folders.borrow_mut().insert(real);
            Ok(())
        }

        fn append(&self, path: &Path, data: &[u8]) -> Result<()> {
            let mut files = self.files.borrow_mut();
            files.entry(self.real(path)).or_default().extend(data);
            Ok(())
        }
    }

    #[test]
    fn a_git_tree_is_found_from_any_path_that_leads_into_it() {
        let files = FakeFiles::default();
        for folder in ["/repo", "/repo/.git", "/repo/deep", "/worktree", "/plain"] {
            files.add_folder(folder);
        }
        // A linked worktree has a file named .git.
        files
            .create(Path::new("/worktree/.git"), b"gitdir: /repo/.git")
            .unwrap();
        for (link, target) in [("/work/link", "/repo/deep"), ("/work/out", "/plain")] {
            files.links.borrow_mut().insert(link.into(), target.into());
        }
        let tree = |path: &str| git_tree(&files, Path::new(path)).unwrap();
        for path in [
            "/repo/out.json",
            "/repo/deep/new/newer/out.json",
            "/repo/deep",
            "link/out.json",
            "link/new/folder",
        ] {
            assert_eq!(tree(path), Some("/repo".into()), "{path}");
        }
        assert_eq!(tree("/worktree/out.json"), Some("/worktree".into()));
        for path in ["out.json", "new/folder", "/plain/out.json", "out/x.json"] {
            assert_eq!(tree(path), None, "{path}");
        }
        assert!(git_tree(&files, Path::new("missing/../../repo/new")).is_err());

        files.add_folder("/work/.git");
        for path in ["out.json", "./out.json", "new/folder"] {
            assert_eq!(tree(path), Some("/work".into()), "{path}");
        }
    }

    #[cfg(unix)]
    fn temporary_folder() -> PathBuf {
        let root = std::env::temp_dir().join(format!("qbo-files-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::canonicalize(root).unwrap()
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "integration: writes files in a temporary directory"]
    fn a_folder_and_its_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = temporary_folder();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        PrivateFiles.prepare_folder(&root).unwrap();
        let file = root.join("a.jsonl");
        PrivateFiles.append(&file, b"1\n").unwrap();
        PrivateFiles.append(&file, b"2\n").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"1\n2\n");
        assert_eq!((mode(&root), mode(&file)), (0o700, 0o600));
        assert!(PrivateFiles.prepare_folder(&root).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "integration: writes files in a temporary directory"]
    fn a_new_file_is_private_and_nothing_is_ever_replaced() {
        let root = temporary_folder();
        let file = root.join("a.json");
        PrivateFiles.create(&file, b"1\n").unwrap();
        assert_eq!(mode(&file), 0o600);
        let dangling = root.join("dangling");
        std::os::unix::fs::symlink(root.join("elsewhere"), &dangling).unwrap();
        // A device would turn a capture into terminal output.
        for taken in [file.as_path(), &dangling, Path::new("/dev/stdout")] {
            let error = PrivateFiles.create(taken, b"2\n").unwrap_err().to_string();
            assert!(error.contains("already exists"), "{error}");
        }
        assert_eq!(fs::read(&file).unwrap(), b"1\n");
        assert!(!root.join("elsewhere").exists());
        assert!(PrivateFiles.create(&root.join("no/a.json"), b"").is_err());
        PrivateFiles.remove(&file).unwrap();
        assert!(!file.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "integration: writes files in a temporary directory"]
    fn a_real_git_tree_is_found_through_links_and_missing_folders() {
        let root = temporary_folder();
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir(repo.join("deep")).unwrap();
        std::os::unix::fs::symlink(repo.join("deep"), root.join("link")).unwrap();
        let tree = |path: PathBuf| git_tree(&PrivateFiles, &path);
        for path in ["repo/a.json", "link/a.json", "link/new/newer", "link/../a"] {
            assert_eq!(tree(root.join(path)).unwrap(), Some(repo.clone()), "{path}");
        }
        assert_eq!(tree(root.join("a.json")).unwrap(), None);
        assert!(tree(root.join("missing/../repo/a.json")).is_err());
        // The tests run in this project's own folder, so a bare name is in a tree.
        assert!(tree("a.json".into()).unwrap().is_some());
        fs::remove_dir_all(root).unwrap();
    }
}
