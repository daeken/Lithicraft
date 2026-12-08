//! Where rendered PNG evidence is written.
//!
//! Both modes are fixed by the operator at process start; nothing here can be
//! chosen or influenced by an MCP caller.
//!
//! - [`OutputDir::Exact`] (`--out-dir <path>`): the operator named one directory.
//!   It is created on demand and files land directly inside it. A symlinked
//!   operator directory is allowed, because the operator asked for that path.
//! - [`OutputDir::Private`] (the default): a fresh directory created atomically
//!   directly under the system temp directory at startup, mode `0700` on Unix,
//!   named `lithicraft-mcp-<pid>-<nonce>`. There is no shared, pre-creatable
//!   intermediate component that another local user could plant.
//!
//! Files are always opened with `O_CREAT | O_EXCL` (`create_new`), so a file or
//! symlink already sitting at the target path makes the save fail and is left
//! untouched. Names carry a per-launch tag, so two servers sharing one
//! `--out-dir` cannot collide.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};

/// How many distinct candidate names to try before giving up on a private dir.
const PRIVATE_DIR_ATTEMPTS: u64 = 8;

/// Operator-chosen output location.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OutputDir {
    /// Write into this exact directory, creating it on demand.
    Exact(PathBuf),
    /// Create a fresh private directory under the system temp directory.
    #[default]
    Private,
}

#[derive(Clone, Debug)]
enum Target {
    Exact(PathBuf),
    Private(PathBuf),
}

/// A prepared output location: resolves the mode once and remembers the
/// per-launch tag used in file names.
#[derive(Debug)]
pub struct OutputSink {
    target: Target,
    run_tag: String,
}

impl OutputSink {
    /// Resolves `dir` at startup.
    ///
    /// [`OutputDir::Private`] creates its directory here, so a server that cannot
    /// get a safe place to write refuses to start instead of failing per call.
    /// [`OutputDir::Exact`] does no I/O yet; the operator's directory is created
    /// when the first PNG is saved.
    pub fn prepare(dir: OutputDir) -> anyhow::Result<Self> {
        let run_tag = format!("{:x}-{:016x}", std::process::id(), unix_nanos());
        let target = match dir {
            OutputDir::Exact(path) => Target::Exact(path),
            OutputDir::Private => Target::Private(create_private_dir()?),
        };
        Ok(Self { target, run_tag })
    }

    /// The directory this sink writes into.
    pub fn directory(&self) -> &Path {
        match &self.target {
            Target::Exact(path) | Target::Private(path) => path,
        }
    }

    /// Path this sink would use for one render. Names include the launch tag, so
    /// a second server pointed at the same `--out-dir` never reuses one.
    fn path_for(&self, scene: &str, width: u32, height: u32, sequence: u64) -> PathBuf {
        self.directory().join(format!(
            "render-{}-{scene}-{width}x{height}-{sequence:04}.png",
            self.run_tag
        ))
    }

    /// Path for one session frame. The launch and session ids are opaque and
    /// server-chosen; they make two controllers' screenshots distinguishable
    /// even when they share one operator directory.
    fn session_path_for(
        &self,
        launch_id: &str,
        session_id: &str,
        marker_slab: u8,
        width: u32,
        height: u32,
        frame_index: u64,
    ) -> PathBuf {
        self.directory().join(format!(
            "render-{}-session-{launch_id}-{session_id}-slab{marker_slab}-{width}x{height}-frame-{frame_index:04}.png",
            self.run_tag
        ))
    }

    /// Writes `png` to a fresh file, refusing to replace anything already there.
    ///
    /// `Err` carries a message naming the path and the reason; the caller reports
    /// it as `save_error` and still returns the inline image.
    pub fn save(
        &self,
        scene: &str,
        width: u32,
        height: u32,
        sequence: u64,
        png: &[u8],
    ) -> Result<PathBuf, String> {
        let path = self.path_for(scene, width, height, sequence);
        self.write_new(path, png)
    }

    /// Saves one session frame under a name carrying both opaque ids.
    #[allow(clippy::too_many_arguments)]
    pub fn save_session_frame(
        &self,
        launch_id: &str,
        session_id: &str,
        marker_slab: u8,
        width: u32,
        height: u32,
        frame_index: u64,
        png: &[u8],
    ) -> Result<PathBuf, String> {
        let path = self.session_path_for(
            launch_id,
            session_id,
            marker_slab,
            width,
            height,
            frame_index,
        );
        self.write_new(path, png)
    }

    fn write_new(&self, path: PathBuf, png: &[u8]) -> Result<PathBuf, String> {
        match &self.target {
            Target::Exact(directory) => std::fs::create_dir_all(directory)
                .map_err(|error| format!("{}: {error}", directory.display()))?,
            Target::Private(directory) => verify_private_dir(directory)?,
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| {
                if error.kind() == ErrorKind::AlreadyExists {
                    format!(
                        "{}: refusing to overwrite an existing file or symlink",
                        path.display()
                    )
                } else {
                    format!("{}: {error}", path.display())
                }
            })?;
        if let Err(error) = file.write_all(png) {
            // The file is ours (O_EXCL created it) and the name is unique, so
            // removing the partial write cannot race another writer.
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(format!("{}: {error}", path.display()));
        }
        Ok(path)
    }
}

/// `target` must still be the real directory this sink created, not a symlink a
/// local attacker swapped in after startup.
fn verify_private_dir(directory: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(()),
        Ok(_) => Err(format!(
            "{}: output directory is no longer a real directory; refusing to write",
            directory.display()
        )),
        Err(error) => Err(format!("{}: {error}", directory.display())),
    }
}

fn create_private_dir() -> anyhow::Result<PathBuf> {
    let base = std::env::temp_dir();
    let mut last_error = None;
    for attempt in 0..PRIVATE_DIR_ATTEMPTS {
        let mut name = format!(
            "lithicraft-mcp-{}-{:016x}",
            std::process::id(),
            unix_nanos()
        );
        if attempt > 0 {
            name.push_str(&format!("-{attempt}"));
        }
        let path = base.join(name);
        match create_dir_private(&path) {
            Ok(()) => {
                // `mkdir` never follows a final symlink, so a name that already
                // existed could not have reached this arm. Re-check anyway and
                // fail closed rather than write somewhere unexpected.
                if !std::fs::symlink_metadata(&path)
                    .map(|metadata| metadata.file_type().is_dir())
                    .unwrap_or(false)
                {
                    bail!(
                        "{}: created output directory is not a plain directory",
                        path.display()
                    );
                }
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                last_error = Some(error);
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("creating private output directory {}", path.display())
                });
            }
        }
    }
    Err(last_error.expect("at least one attempt")).with_context(|| {
        format!(
            "no unused private output directory name under {} after {PRIVATE_DIR_ATTEMPTS} attempts",
            base.display()
        )
    })
}

/// Atomic, non-recursive directory creation with mode `0700` on Unix.
///
/// The mode is Unix-only: on Windows `DirBuilder` has no permission argument,
/// so the directory inherits its parent's ACLs and there is no owner-only
/// guarantee. `mode` is still set where the platform has it.
fn create_dir_private(path: &Path) -> std::io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    /// Unique suffix for test directories; never used by the server itself.
    static NONCE: AtomicU64 = AtomicU64::new(0);

    fn unique_dir(label: &str) -> PathBuf {
        let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "lithicraft-mcp-output-test-{}-{label}-{nonce}-{:016x}",
            std::process::id(),
            unix_nanos()
        ))
    }

    fn exact_sink() -> (OutputSink, PathBuf) {
        let directory = unique_dir("exact");
        let sink = OutputSink::prepare(OutputDir::Exact(directory.clone())).expect("prepare");
        (sink, directory)
    }

    #[test]
    fn exact_mode_creates_the_directory_and_writes_one_file() {
        let (sink, directory) = exact_sink();
        let path = sink.save("default", 64, 48, 1, b"png-bytes").expect("save");
        assert!(path.starts_with(&directory), "{} escaped", path.display());
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with(&format!("render-{}", sink.run_tag)),
            "{name}"
        );
        assert!(name.ends_with("-default-64x48-0001.png"), "{name}");
        assert_eq!(std::fs::read(&path).unwrap(), b"png-bytes");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn session_frames_carry_both_opaque_ids_and_do_not_collide() {
        let (sink, directory) = exact_sink();
        let first = sink
            .save_session_frame("launch-a", "session-a", 0, 64, 48, 1, b"first")
            .expect("first frame");
        let second = sink
            .save_session_frame("launch-a", "session-b", 3, 64, 48, 1, b"second")
            .expect("second frame");
        assert_ne!(first, second);
        for (path, session) in [(&first, "session-a"), (&second, "session-b")] {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.contains("-launch-a-"), "{name}");
            assert!(name.contains(&format!("-{session}-")), "{name}");
            assert!(name.ends_with("-64x48-frame-0001.png"), "{name}");
        }
        assert_eq!(std::fs::read(&first).unwrap(), b"first");
        assert_eq!(std::fs::read(&second).unwrap(), b"second");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn save_refuses_to_overwrite_a_preexisting_file() {
        let (sink, directory) = exact_sink();
        std::fs::create_dir_all(&directory).unwrap();
        let path = sink.path_for("default", 64, 48, 1);
        std::fs::write(&path, b"preexisting").unwrap();
        let error = sink
            .save("default", 64, 48, 1, b"new-bytes")
            .expect_err("an existing file must not be overwritten");
        assert!(error.contains("refusing to overwrite"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"preexisting");
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn save_refuses_to_follow_a_preexisting_symlink() {
        use std::os::unix::fs::symlink;

        let (sink, directory) = exact_sink();
        std::fs::create_dir_all(&directory).unwrap();
        let victim = unique_dir("victim");
        std::fs::write(&victim, b"victim-bytes").unwrap();
        for sequence in 1..=2u64 {
            let path = sink.path_for("default", 64, 48, sequence);
            // Sequence 1: symlink to a real file. Sequence 2: dangling symlink.
            if sequence == 1 {
                symlink(&victim, &path).unwrap();
            } else {
                symlink(directory.join("missing"), &path).unwrap();
            }
            let error = sink
                .save("default", 64, 48, sequence, b"new-bytes")
                .expect_err("a symlink must not be followed or replaced");
            assert!(error.contains("refusing to overwrite"), "{error}");
            assert!(
                std::fs::symlink_metadata(&path)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "the symlink was replaced by a regular file"
            );
        }
        assert_eq!(std::fs::read(&victim).unwrap(), b"victim-bytes");
        std::fs::remove_dir_all(&directory).unwrap();
        std::fs::remove_file(&victim).unwrap();
    }

    #[test]
    fn two_launches_produce_distinct_private_directories() {
        let first = create_private_dir().expect("first private dir");
        let second = create_private_dir().expect("second private dir");
        assert_ne!(first, second);
        for directory in [&first, &second] {
            let metadata = std::fs::symlink_metadata(directory).expect("metadata");
            assert!(
                metadata.file_type().is_dir(),
                "{} is not a dir",
                directory.display()
            );
            assert!(!metadata.file_type().is_symlink());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
            }
        }
        std::fs::remove_dir(&first).unwrap();
        std::fs::remove_dir(&second).unwrap();
    }

    #[test]
    fn private_creation_never_reuses_an_existing_directory_or_symlink() {
        let existing = unique_dir("existing");
        std::fs::create_dir_all(&existing).unwrap();
        let error = create_dir_private(&existing).expect_err("an existing dir must not be reused");
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = unique_dir("link");
            symlink(&existing, &link).unwrap();
            let error =
                create_dir_private(&link).expect_err("a symlink must not be followed or reused");
            assert_eq!(error.kind(), ErrorKind::AlreadyExists);
            assert!(
                std::fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            std::fs::remove_file(&link).unwrap();
        }
        std::fs::remove_dir_all(&existing).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_sink_refuses_a_directory_swapped_for_a_symlink() {
        use std::os::unix::fs::symlink;

        let sink = OutputSink::prepare(OutputDir::Private).expect("prepare");

        // Replace the sink's directory with a symlink to somewhere else, as a
        // local attacker could after startup.
        let elsewhere = unique_dir("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let original = sink.directory().to_path_buf();
        let moved = original.with_extension("moved");
        std::fs::rename(&original, &moved).unwrap();
        symlink(&elsewhere, &original).unwrap();

        let error = sink
            .save("default", 64, 48, 1, b"new-bytes")
            .expect_err("a swapped-in symlink must not be followed");
        assert!(error.contains("no longer a real directory"), "{error}");
        assert!(
            std::fs::read_dir(&elsewhere).unwrap().next().is_none(),
            "bytes were written through the symlink"
        );

        std::fs::remove_file(&original).unwrap();
        std::fs::remove_dir(&moved).unwrap();
        std::fs::remove_dir(&elsewhere).unwrap();
    }

    #[test]
    fn private_sink_writes_inside_its_own_directory() {
        let sink = OutputSink::prepare(OutputDir::Private).expect("prepare");
        let path = sink.save("marker-moved", 64, 48, 2, b"png").expect("save");
        assert!(path.starts_with(sink.directory()));
        assert_eq!(std::fs::read(&path).unwrap(), b"png");
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(sink.directory()).unwrap();
    }
}
