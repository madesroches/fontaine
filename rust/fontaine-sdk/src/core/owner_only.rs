//! Files only the current user can read: mode 0600 on Unix, a current-user-only protected
//! DACL on Windows. Restrictions are applied when the file is created, so there is no window
//! where it is world-readable, and a pre-existing file is tightened before anything is written.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

/// Opens `path` for writing. `append` keeps existing content; otherwise the file is truncated.
pub fn open(path: &Path, append: bool) -> io::Result<File> {
    imp::open(path, append)
}

/// Creates the file `path` for writing, readable only by the current user. An existing file is
/// an `AlreadyExists` error, so the caller never writes into one it did not create.
pub fn create_new(path: &Path) -> io::Result<File> {
    imp::create_new(path)
}

/// Opens the append-mode lock file at `path`. Unlike `open`, other handles may hold it open for
/// writing too: on Windows a write-denying share mode would fail a second holder's open with a
/// sharing violation instead of letting `File::lock` block, so only the lock decides ownership.
pub fn open_lock(path: &Path) -> io::Result<File> {
    imp::open_lock(path)
}

/// Creates the directory `path`, whose parent must exist, readable only by the current user:
/// mode 0700 on Unix, a protected current-user-only DACL that children inherit on Windows. An
/// existing directory is an `AlreadyExists` error, so the caller learns it did not create it.
pub fn create_dir(path: &Path) -> io::Result<()> {
    imp::create_dir(path)
}

/// Removes the directory tree at `path`; a missing one is success. A tree holding read-only
/// entries is made writable and removed again: on Unix a `0555` directory (a Go module cache,
/// say) fails the unlink of its children with `EACCES`, and on Windows the read-only attribute
/// fails the delete with access denied. Windows also reports a file a scanner or a just-exited
/// child still has open as access denied or, without FILE_SHARE_DELETE, as a sharing violation
/// (which std leaves uncategorized), so both are retried briefly.
pub fn remove_dir_all_retrying(path: &Path) -> io::Result<()> {
    match remove_with_retries(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            make_tree_writable(path)?;
            remove_with_retries(path)
        }
        other => other,
    }
}

fn remove_with_retries(path: &Path) -> io::Result<()> {
    let attempts = if cfg!(windows) { 5 } else { 1 };
    for attempt in 1..=attempts {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt < attempts && is_transient_removal_error(&e) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("the last attempt returns")
}

/// Gives the current user write access to every real directory in the tree at `path`, so the
/// entries inside them can be unlinked, and to every file on Windows, where the read-only
/// attribute blocks the delete itself. Links are neither changed nor descended into: a link to a
/// directory outside the tree would widen the repair to a directory the removal was never asked
/// to touch, and the remover unlinks the link itself once its parent is writable.
#[cfg(unix)]
fn make_tree_writable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let Some(meta) = gone_is_ok(std::fs::symlink_metadata(path))? else {
        return Ok(());
    };
    if !meta.file_type().is_dir() {
        return Ok(());
    }
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        let writable = std::fs::Permissions::from_mode(mode | 0o700);
        if gone_is_ok(std::fs::set_permissions(path, writable))?.is_none() {
            return Ok(());
        }
    }
    // Top-down, so a `0000` directory can be opened by the `read_dir` below.
    let Some(entries) = gone_is_ok(std::fs::read_dir(path))? else {
        return Ok(());
    };
    for entry in entries {
        let Some(entry) = gone_is_ok(entry)? else {
            continue;
        };
        let Some(file_type) = gone_is_ok(entry.file_type())? else {
            continue;
        };
        if file_type.is_dir() {
            make_tree_writable(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn make_tree_writable(path: &Path) -> io::Result<()> {
    let Some(meta) = gone_is_ok(std::fs::symlink_metadata(path))? else {
        return Ok(());
    };
    // A junction or symlink is a reparse point, and clearing attributes through one would reach
    // its target.
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if gone_is_ok(imp::clear_readonly(path))?.is_none() {
        return Ok(());
    }
    if !meta.file_type().is_dir() {
        return Ok(());
    }
    let Some(entries) = gone_is_ok(std::fs::read_dir(path))? else {
        return Ok(());
    };
    for entry in entries {
        let Some(entry) = gone_is_ok(entry)? else {
            continue;
        };
        let Some(file_type) = gone_is_ok(entry.file_type())? else {
            continue;
        };
        if !file_type.is_symlink() {
            make_tree_writable(&entry.path())?;
        }
    }
    Ok(())
}

/// An entry that has already vanished is done, so racing the tree's own disappearance is
/// harmless whatever the caller is in the middle of.
fn gone_is_ok<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn is_transient_removal_error(e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    e.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows) && e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

/// The current user's SID in string form; what a current-user-only DACL must name.
#[cfg(windows)]
pub use imp::current_user_sid;

/// Replaces the content of `path`.
pub fn write(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = open(path, false)?;
    file.write_all(contents)?;
    file.flush()
}

/// Replaces the content of `path` all at once: a reader holding the file's shared lock
/// ([`crate::core::file_lock::read_shared`]) sees the old or the new content, and a failed write leaves
/// the old file in place. On Windows an unlocked reader can briefly find the file missing or
/// access denied. The result is owner-only.
pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    replace(path, Access::OwnerOnly, |file| file.write_all(contents))
}

/// [`write_atomic`] for a file that is the user's own document: an existing file keeps its
/// permissions instead of being tightened to owner-only.
pub fn write_atomic_keeping_mode(path: &Path, contents: &[u8]) -> io::Result<()> {
    replace(path, Access::KeepExisting, |file| file.write_all(contents))
}

/// [`write_atomic_keeping_mode`] for a file that lives in a repository's work tree: an existing
/// file keeps its permissions, and a new one gets the mode `File::create` would give it (0666
/// less the umask on Unix, the inherited ACL on Windows) rather than the temporary file's 0600.
pub fn write_atomic_default_mode(path: &Path, contents: &[u8]) -> io::Result<()> {
    replace(path, Access::Default, |file| file.write_all(contents))
}

enum Access {
    OwnerOnly,
    KeepExisting,
    Default,
}

// The writer closure is the injection point for the interrupted-write test.
fn replace(
    path: &Path,
    access: Access,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let target = link_target(path)?;
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut prefix = std::ffi::OsString::from(".");
    prefix.push(target.file_name().unwrap_or_default());
    prefix.push(".");
    // A unique name per call lets concurrent replacers of one file coexist; the TempPath
    // deletes the file on any early return.
    let mut builder = tempfile::Builder::new();
    builder.prefix(&prefix).suffix(".tmp");
    #[cfg(unix)]
    if matches!(access, Access::Default) {
        use std::os::unix::fs::PermissionsExt;
        // The open's mode is filtered by the umask, as `File::create`'s is.
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let tmp = builder.tempfile_in(dir)?.into_temp_path();

    let mut file = match access {
        Access::OwnerOnly => open(&tmp, false)?,
        Access::KeepExisting | Access::Default => {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&tmp)?;
            if let Ok(meta) = std::fs::metadata(&target) {
                file.set_permissions(meta.permissions())?;
            }
            file
        }
    };
    write(&mut file)?;
    file.flush()?;
    file.sync_all()?;
    drop(file);

    let mut tmp = tmp;
    // tempfile marks the file temporary on Windows; a persisted file must not keep that mark.
    imp::clear_temporary(&tmp)?;
    // std's rename, unlike `TempPath::persist`, falls back on Windows to a POSIX-semantics rename,
    // which replaces a target other handles hold open (a reader, a racing replacer's
    // canonicalize); a plain MoveFileExW refuses that with access denied. The retry covers a
    // handle that denies delete sharing (a scanner), which no rename can replace.
    let attempts = if cfg!(windows) { 5 } else { 1 };
    for attempt in 1..=attempts {
        match std::fs::rename(&tmp, &target) {
            Ok(()) => {
                tmp.disable_cleanup(true);
                return Ok(());
            }
            Err(e) if attempt < attempts && e.kind() == io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("the last attempt returns")
}

/// Follows `path` through symlinks to the file a replace must land on, or the link itself would
/// become a regular file. Only the links are read: `canonicalize` opens the file, and on Windows a
/// handle to a file that a concurrent replace has just superseded resolves into
/// `$Extend\$Deleted`.
fn link_target(path: &Path) -> io::Result<std::path::PathBuf> {
    // The usual ELOOP limit.
    const MAX_LINKS: usize = 40;
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let next = std::fs::read_link(&current)?;
                current = match current.parent() {
                    Some(parent) if next.is_relative() => parent.join(next),
                    _ => next,
                };
            }
            _ => return Ok(current),
        }
    }
    Err(io::Error::other(format!(
        "{} goes through more than {MAX_LINKS} symlinks",
        path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_read_only_tree_is_removed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("scratch");
        let secret = tree.join("closed");
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(secret.join("f"), b"x").unwrap();
        crate::core::test_support::go_module_cache(&tree);
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();

        remove_dir_all_retrying(&tree).unwrap();
        assert!(!tree.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_the_tree_is_not_followed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o500)).unwrap();

        let tree = dir.path().join("tree");
        let locked = tree.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("f"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("link")).unwrap();
        std::os::unix::fs::symlink(&outside, locked.join("inner_link")).unwrap();
        // The read-only directory fails the first removal, so the repair walk runs on `locked`
        // and on the link inside it.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();

        remove_dir_all_retrying(&tree).unwrap();
        assert!(!tree.exists());
        assert_eq!(
            std::fs::symlink_metadata(&outside)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o500
        );
        // The mode assertion above needs `outside` closed; restoring it lets the temp dir go.
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    }

    #[cfg(windows)]
    #[test]
    fn a_read_only_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        let nested = tree.join("nested");
        let locked = nested.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        for file in [
            tree.join("f.txt"),
            nested.join("g.txt"),
            locked.join("h.txt"),
        ] {
            std::fs::write(&file, b"x").unwrap();
            let mut perms = std::fs::metadata(&file).unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(&file, perms).unwrap();
            assert!(std::fs::metadata(&file).unwrap().permissions().readonly());
        }
        // A read-only directory is the Windows analogue of a Unix `0555` one.
        let mut perms = std::fs::metadata(&locked).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&locked, perms).unwrap();
        assert!(std::fs::metadata(&locked).unwrap().permissions().readonly());

        remove_dir_all_retrying(&tree).unwrap();
        assert!(!tree.exists());
    }

    #[test]
    fn an_interrupted_write_keeps_the_old_content_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.txt");
        write_atomic(&path, b"old").unwrap();
        let result = replace(&path, Access::OwnerOnly, |file| {
            file.write_all(b"ha")?;
            Err(io::Error::other("disk full"))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("data.txt")]);
    }
}

#[cfg(unix)]
mod imp {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    pub fn create_dir(path: &Path) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }

    pub fn open_lock(path: &Path) -> io::Result<File> {
        open(path, true)
    }

    pub fn clear_temporary(_: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn create_new(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }

    pub fn open(path: &Path, append: bool) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).mode(0o600);
        if append {
            options.append(true);
        }
        let file = options.open(path)?;
        // `mode` only applies to newly created files.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        if !append {
            file.set_len(0)?;
        }
        Ok(file)
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::{self, Seek, SeekFrom};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GENERIC_WRITE, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
        PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        OPEN_ALWAYS, SetFileAttributesW,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// The current user's SID in string form, from the process token.
    pub fn current_user_sid() -> io::Result<String> {
        // SAFETY: every pointer handed to the Win32 calls is to a live local; the token handle is
        // closed once on every path after it is opened, and the SID string from
        // ConvertSidToStringSidW is NUL-terminated and freed once with LocalFree after it is copied.
        unsafe {
            let mut token: HANDLE = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let result = (|| {
                let mut len = 0u32;
                GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
                // u64 backing gives the 8-byte alignment TOKEN_USER requires.
                let mut buf = vec![0u64; (len as usize).div_ceil(8)];
                if GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
                    == 0
                {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: the buffer is 8-byte aligned and was filled with a TOKEN_USER by the
                // successful GetTokenInformation call above; it outlives this borrow.
                let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
                let mut sid_str: *mut u16 = null_mut();
                if ConvertSidToStringSidW(user.User.Sid, &mut sid_str) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut n = 0;
                while *sid_str.add(n) != 0 {
                    n += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(sid_str, n));
                LocalFree(sid_str.cast());
                Ok(s)
            })();
            CloseHandle(token);
            result
        }
    }

    /// A security descriptor granting full control to the current user alone, with
    /// inheritance from the parent blocked. A directory's grant is inherited by what is
    /// created in it. Free with `LocalFree`.
    fn descriptor(directory: bool) -> io::Result<*mut c_void> {
        let inherit = if directory { "OICI" } else { "" };
        let sddl: Vec<u16> = format!("D:P(A;{inherit};FA;;;{})", current_user_sid()?)
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sd: *mut c_void = null_mut();
        // SAFETY: `sddl` is NUL-terminated and outlives the call; `sd` is a valid out-pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(sd)
    }

    pub fn open(path: &Path, append: bool) -> io::Result<File> {
        open_shared(path, append, FILE_SHARE_READ)
    }

    pub fn open_lock(path: &Path) -> io::Result<File> {
        open_shared(path, true, FILE_SHARE_READ | FILE_SHARE_WRITE)
    }

    pub fn create_new(path: &Path) -> io::Result<File> {
        let sd = descriptor(false)?;
        // CREATE_NEW fails with ERROR_FILE_EXISTS, which std maps to `AlreadyExists`; the
        // descriptor in the creation attributes is then the file's whole DACL.
        // SAFETY: `sd` came from `descriptor` and is freed only after this call.
        let result = unsafe { open_with(path, false, FILE_SHARE_READ, CREATE_NEW, sd) };
        // SAFETY: `sd` was allocated by `descriptor` with LocalAlloc semantics and is freed once here.
        unsafe { LocalFree(sd) };
        result
    }

    pub fn clear_temporary(path: &Path) -> io::Result<()> {
        let wide_path = wide(path);
        // SAFETY: `wide_path` is NUL-terminated and outlives the call.
        if unsafe { SetFileAttributesW(wide_path.as_ptr(), FILE_ATTRIBUTE_NORMAL) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Clears the read-only attribute on `path`, keeping its other attributes. Only the read-only
    /// bit makes a delete fail, so the rest is left as it is.
    pub fn clear_readonly(path: &Path) -> io::Result<()> {
        let wide_path = wide(path);
        // SAFETY: `wide_path` is NUL-terminated and outlives both calls.
        let attributes = unsafe { GetFileAttributesW(wide_path.as_ptr()) };
        if attributes == INVALID_FILE_ATTRIBUTES {
            return Err(io::Error::last_os_error());
        }
        if attributes & FILE_ATTRIBUTE_READONLY == 0 {
            return Ok(());
        }
        let cleared = attributes & !FILE_ATTRIBUTE_READONLY;
        // SAFETY: `wide_path` is NUL-terminated and outlives both calls.
        if unsafe { SetFileAttributesW(wide_path.as_ptr(), cleared) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn open_shared(path: &Path, append: bool, share: u32) -> io::Result<File> {
        let sd = descriptor(false)?;
        // SAFETY: `sd` came from `descriptor` and is freed only after this call.
        let result = unsafe { open_with(path, append, share, OPEN_ALWAYS, sd) };
        // SAFETY: `sd` was allocated by `descriptor` with LocalAlloc semantics and is freed once here.
        unsafe { LocalFree(sd) };
        result
    }

    pub fn create_dir(path: &Path) -> io::Result<()> {
        let sd = descriptor(true)?;
        let wide_path = wide(path);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        // SAFETY: `wide_path` is NUL-terminated and `attributes` points at the live descriptor `sd`;
        // both outlive the call.
        let created = unsafe { CreateDirectoryW(wide_path.as_ptr(), &attributes) };
        let result = if created == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        // SAFETY: `sd` was allocated by `descriptor` with LocalAlloc semantics and is freed once here.
        unsafe { LocalFree(sd) };
        result
    }

    /// # Safety
    /// `sd` must point at a valid security descriptor that stays alive for the call.
    unsafe fn open_with(
        path: &Path,
        append: bool,
        share: u32,
        disposition: u32,
        sd: *mut c_void,
    ) -> io::Result<File> {
        let wide_path = wide(path);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        // SAFETY: `wide_path` is NUL-terminated and `attributes` points at the caller's valid `sd`.
        let handle = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                GENERIC_WRITE,
                share,
                &attributes,
                disposition,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // OPEN_ALWAYS reports ERROR_ALREADY_EXISTS on success when the file was already there;
        // its DACL was not set by the creation attributes, so replace it.
        // SAFETY: reads the calling thread's last-error value, set by the CreateFileW call above.
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // SAFETY: `handle` is a valid, open file handle that nothing else owns; `File` takes it over.
        let mut file = unsafe { File::from_raw_handle(handle) };
        if existed {
            let mut present = 0;
            let mut defaulted = 0;
            let mut dacl = null_mut();
            // SAFETY: `sd` is valid (caller contract) and the out-pointers are live locals.
            let ok =
                unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) };
            if ok == 0 || present == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `wide_path` is NUL-terminated and outlives the call; `dacl` points into `sd`,
            // which is still alive.
            let status = unsafe {
                SetNamedSecurityInfoW(
                    wide_path.as_ptr().cast_mut(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    dacl,
                    null(),
                )
            };
            if status != 0 {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
        }
        if append {
            file.seek(SeekFrom::End(0))?;
        } else {
            file.set_len(0)?;
        }
        Ok(file)
    }
}
