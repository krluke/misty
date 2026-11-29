//! 権限较高的なWayland globalを許可するクライアントの実行ファイル同定。
//!
//! basenameだけの比較は、別用户在同名実行ファイルを用意しただけで
//! 権限を奪えるため許可しない。許可設定は起動時にPATH/絶対パスから
//! canonical pathへ解決し、device/inodeとsize/mode/owner/ctimeのmetadata
//! stampへ固定する。接続時は `/proc/<pid>/exe` から同じ値を取得して照合する。

#[cfg(test)]
use std::fs::Metadata;

use std::{
    ffi::OsStr,
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// 実行ファイルを同定する情報。
///
/// path/device/inodeに加え、allowlist解決後のファイル更新を検出する
/// metadata stampも保持する。owner/group/otherの書込許可や所有者を検査し、
/// 別userやworld-writableな実行fileを信頼しない。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExecutableIdentity {
    canonical_path: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    mode: u32,
    owner_uid: u32,
    ctime_sec: i64,
    ctime_nsec: i64,
}

impl ExecutableIdentity {
    fn from_path(path: &Path) -> io::Result<Self> {
        let canonical_path = path.canonicalize()?;
        let metadata = std::fs::metadata(&canonical_path)?;
        Self::from_metadata(canonical_path, &metadata)
    }

    fn from_metadata(canonical_path: PathBuf, metadata: &std::fs::Metadata) -> io::Result<Self> {
        let mode = metadata.permissions().mode();
        if !metadata.is_file() || mode & 0o111 == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "not an executable regular file",
            ));
        }
        let current_uid = std::fs::metadata("/proc/self")?.uid();
        validate_file_permissions(mode, metadata.uid(), current_uid)?;
        Ok(Self {
            canonical_path,
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            mode,
            owner_uid: metadata.uid(),
            ctime_sec: metadata.ctime(),
            ctime_nsec: metadata.ctime_nsec(),
        })
    }

    fn matches(&self, other: &Self) -> bool {
        self.canonical_path == other.canonical_path
            && self.device == other.device
            && self.inode == other.inode
            && self.size == other.size
            && self.mode == other.mode
            && self.owner_uid == other.owner_uid
            && self.ctime_sec == other.ctime_sec
            && self.ctime_nsec == other.ctime_nsec
    }
}

/// 実行fileの権限と所有者を検証する。
///
/// root所有、またはcompositor実行user所有だけを信頼する。group/otherへの
/// 書込許可があると別userが同一inodeの内容を改変できるため拒否する。
fn validate_file_permissions(mode: u32, owner_uid: u32, current_uid: u32) -> io::Result<()> {
    if mode & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "executable is group or world writable",
        ));
    }
    if owner_uid != 0 && owner_uid != current_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "executable is not owned by root or the compositor user",
        ));
    }
    Ok(())
}

/// allowlist解決結果。解決できた実行ファイルと、参照できなかった設定。
#[derive(Debug, Default)]
pub(crate) struct ResolvedAllowlist {
    pub(crate) identities: Vec<ExecutableIdentity>,
    pub(crate) unresolved: Vec<String>,
}

/// 許可設定の1項目を実行ファイルへ解決する。
///
/// `/`を含む設定は絶対パスとして扱い、それ以外はPATH順で探索する。
fn resolve_entry(entry: &str) -> io::Result<ExecutableIdentity> {
    let path = std::env::var_os("PATH")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "PATH is not set"))?;
    resolve_entry_with_path(entry, &path)
}

/// 指定したPATHでallowlist項目を解決する。
///
/// 環境変数PATHはテスト中に変更せず、テストでも同じ検証経路を使えるよう
/// 分離する。PATHの各要素は絶対directoryでなければ拒否する。
fn resolve_entry_with_path(entry: &str, path: &OsStr) -> io::Result<ExecutableIdentity> {
    if entry.starts_with('/') {
        return ExecutableIdentity::from_path(&PathBuf::from(entry));
    }
    if entry.contains('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "relative paths are not allowed; use an absolute path",
        ));
    }
    let directories: Vec<PathBuf> = std::env::split_paths(path).collect();
    if directories.is_empty()
        || directories.iter().any(|directory| {
            !directory.is_absolute() || directory.as_os_str().is_empty() || !directory.is_dir()
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "PATH entries must be absolute directories",
        ));
    }
    let mut last_error = None;
    for candidate in directories
        .into_iter()
        .map(|directory| directory.join(entry))
    {
        match ExecutableIdentity::from_path(&candidate) {
            Ok(identity) => return Ok(identity),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "executable was not found in PATH")
    }))
}

/// 許可リストを起動時に解決する。
pub(crate) fn resolve_allowlist(entries: &[String]) -> ResolvedAllowlist {
    let mut resolved = ResolvedAllowlist::default();
    for entry in entries {
        match resolve_entry(entry) {
            Ok(identity) => {
                if !resolved
                    .identities
                    .iter()
                    .any(|known| known.matches(&identity))
                {
                    resolved.identities.push(identity);
                }
            }
            Err(error) => resolved.unresolved.push(format!("{entry}: {error}")),
        }
    }
    resolved
}

/// 接続中プロセスの実行ファイル情報を取得する。
fn client_identity(pid: i32) -> io::Result<ExecutableIdentity> {
    if pid <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid client pid",
        ));
    }
    let proc_exe = PathBuf::from(format!("/proc/{pid}/exe"));
    let canonical_path = proc_exe.canonicalize()?;
    let metadata = std::fs::metadata(&proc_exe)?;
    ExecutableIdentity::from_metadata(canonical_path, &metadata)
}

/// 接続中プロセスが許可された実行ファイルか。
pub(crate) fn client_exe_allowed(pid: i32, allowed: &[ExecutableIdentity]) -> bool {
    if allowed.is_empty() {
        return false;
    }
    let Ok(identity) = client_identity(pid) else {
        return false;
    };
    allowed.iter().any(|candidate| candidate.matches(&identity))
}

/// canonical path、device/inode、metadata stampを保持する補助。
#[cfg(test)]
fn identity_for_test(path: &Path) -> io::Result<ExecutableIdentity> {
    ExecutableIdentity::from_path(path)
}

/// metadataからdevice/inodeを取り出す補助をテストからも使う。
#[cfg(test)]
fn metadata_identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

#[cfg(test)]
mod tests {
    use super::{
        client_exe_allowed, identity_for_test, metadata_identity, resolve_allowlist,
        resolve_entry_with_path, validate_file_permissions, ExecutableIdentity,
    };
    use std::{
        ffi::OsString,
        fs,
        io::Write,
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temp_executable(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nexus-privileged-{}-{unique}-{name}",
            std::process::id()
        ));
        let mut file = fs::File::create(&path).expect("create temp executable");
        file.write_all(b"test executable")
            .expect("write temp executable");
        drop(file);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("set executable mode");
        path
    }

    fn test_identity() -> ExecutableIdentity {
        ExecutableIdentity {
            canonical_path: PathBuf::from("/bin/example"),
            device: 1,
            inode: 2,
            size: 3,
            mode: 0o700,
            owner_uid: 1000,
            ctime_sec: 4,
            ctime_nsec: 5,
        }
    }

    #[test]
    fn absolute_allowlist_entry_resolves_to_stable_identity() {
        let path = temp_executable("allowed");
        let resolved = resolve_allowlist(&[path.to_string_lossy().into_owned()]);
        assert!(resolved.unresolved.is_empty());
        assert_eq!(resolved.identities.len(), 1);

        let metadata = fs::metadata(&path).expect("metadata");
        let (device, inode) = metadata_identity(&metadata);
        let identity = &resolved.identities[0];
        assert_eq!(
            identity.canonical_path,
            path.canonicalize().expect("canonical path")
        );
        assert_eq!(identity.device, device);
        assert_eq!(identity.inode, inode);
        fs::remove_file(path).ok();
    }

    #[test]
    fn same_basename_in_different_paths_has_different_identity() {
        let first = temp_executable("same-name");
        let second = temp_executable("same-name");
        let first = identity_for_test(&first).expect("first identity");
        let second = identity_for_test(&second).expect("second identity");
        assert_ne!(first, second);
        fs::remove_file(first.canonical_path.clone()).ok();
        fs::remove_file(second.canonical_path.clone()).ok();
    }

    #[test]
    fn current_process_matches_its_resolved_executable() {
        let executable = std::env::current_exe().expect("current executable");
        let identity = identity_for_test(&executable).expect("identity");
        let pid = i32::try_from(std::process::id()).expect("pid fits i32");
        assert!(client_exe_allowed(pid, &[identity]));
        assert!(!client_exe_allowed(pid, &[]));
    }

    #[test]
    fn unresolved_entry_does_not_invalidate_other_entries() {
        let path = temp_executable("still-allowed");
        let resolved = resolve_allowlist(&[
            path.to_string_lossy().into_owned(),
            "./relative-missing".to_string(),
        ]);
        assert_eq!(resolved.identities.len(), 1);
        assert_eq!(resolved.unresolved.len(), 1);
        assert!(resolved.unresolved[0].contains("relative-missing"));
        fs::remove_file(path).ok();
    }

    #[test]
    fn relative_path_entry_is_rejected() {
        let resolved = resolve_allowlist(&["./relative-executable".to_string()]);
        assert!(resolved.identities.is_empty());
        assert_eq!(resolved.unresolved.len(), 1);
    }

    #[test]
    fn symlink_to_the_allowed_executable_matches_but_an_exec_target_does_not() {
        // symlink は canonicalize で同一視できる (allowlist に symlink を
        // 書いても実体と一致する)。
        let real = temp_executable("real-binary");
        let link = real.with_extension("link");
        std::os::unix::fs::symlink(&real, &link).expect("create symlink");
        let real_identity = identity_for_test(&real).expect("real identity");
        let link_identity = identity_for_test(&link).expect("link identity");
        assert_eq!(real_identity, link_identity);

        // 一方 Nix の C ラッパー (makeCWrapper) は symlink ではなく **別binaryを
        // exec** する。接続processの /proc/<pid>/exe は exec 後の実体になるため、
        // ラッパー側のpathを許可しても実体とは一致しない。
        // (NEXUS_IME_CLIENTS には exec 後の実体を指定する必要がある)
        let wrapper = temp_executable("wrapper-binary");
        let wrapper_identity = identity_for_test(&wrapper).expect("wrapper identity");
        assert_ne!(real_identity, wrapper_identity);
        assert!(!wrapper_identity.matches(&real_identity));

        fs::remove_file(link).ok();
        fs::remove_file(real).ok();
        fs::remove_file(wrapper).ok();
    }

    #[test]
    fn relative_or_empty_path_directories_are_rejected() {
        let relative = resolve_entry_with_path("tool", &OsString::from("relative-dir"));
        assert_eq!(
            relative.unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );

        let empty = resolve_entry_with_path("tool", &OsString::from("/usr/bin::/bin"));
        assert_eq!(empty.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn absolute_path_component_must_be_a_directory() {
        let file = temp_executable("not-a-directory");
        let path = OsString::from(file.to_string_lossy().into_owned());
        let error = resolve_entry_with_path("tool", &path).expect_err("file PATH component");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        fs::remove_file(file).ok();
    }

    #[test]
    fn group_or_world_writable_executable_is_rejected() {
        let path = temp_executable("writable");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o707)).expect("set writable mode");
        let error = identity_for_test(&path).expect_err("writable executable must be rejected");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        fs::remove_file(path).ok();
    }

    #[test]
    fn executable_update_invalidates_resolved_identity() {
        let path = temp_executable("updated");
        let before = identity_for_test(&path).expect("initial identity");
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open executable");
        file.write_all(b"changed").expect("update executable");
        drop(file);
        let after = identity_for_test(&path).expect("updated identity");
        assert!(!before.matches(&after));
        fs::remove_file(path).ok();
    }

    #[test]
    fn ownership_and_write_permissions_are_validated() {
        assert!(validate_file_permissions(0o700, 1000, 1000).is_ok());
        assert!(validate_file_permissions(0o700, 0, 1000).is_ok());
        assert_eq!(
            validate_file_permissions(0o700, 1234, 1000)
                .expect_err("foreign owner must be rejected")
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            validate_file_permissions(0o720, 1000, 1000)
                .expect_err("group writable executable must be rejected")
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn identity_equality_requires_path_device_inode_and_metadata_stamp() {
        let identity = test_identity();
        assert!(identity.matches(&identity.clone()));
        assert!(!identity.matches(&ExecutableIdentity {
            inode: 3,
            ..identity.clone()
        }));
        assert!(!identity.matches(&ExecutableIdentity {
            canonical_path: PathBuf::from("/other/example"),
            ..identity.clone()
        }));
        assert!(!identity.matches(&ExecutableIdentity {
            ctime_nsec: 6,
            ..identity.clone()
        }));
        assert!(!identity.matches(&ExecutableIdentity {
            owner_uid: 1234,
            ..identity.clone()
        }));
    }
}
