//! Copying and removing directory trees without following a link out of them.

use std::path::Path;

#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(unix)]
pub fn mode_of(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

pub fn remove(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            let _ = std::fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(path);
        }
        Err(_) => {}
    }
}

#[cfg(unix)]
fn copy_file_into(src: &Path, dest: &Path, mode: u32) -> std::io::Result<()> {
    // Remove first: a copy would otherwise follow a symlink at the destination.
    remove(dest);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(src, dest)?;
    set_mode(dest, mode);
    Ok(())
}

/// Copy the worktree into the upload directory. Symlinks stay symlinks unless
/// `dereference_external` (only the adapters' per-run state, whose links
/// carry credentials into the sandbox) and they leave the tree: a checked-in
/// link to ~/.ssh must never become an upload of the host's private key.
#[cfg(unix)]
pub fn copy_tree(src: &Path, dest: &Path, root: &Path, dereference_external: bool) -> std::io::Result<()> {
    let Ok(info) = std::fs::symlink_metadata(src) else { return Ok(()) };
    if info.file_type().is_symlink() {
        let link = std::fs::read_link(src)?;
        let target = crate::git::normalize(&src.parent().unwrap_or(Path::new("/")).join(&link));
        let inside = target == root || target.starts_with(root);
        if inside || !dereference_external {
            remove(dest);
            let _ = std::os::unix::fs::symlink(&link, dest);
            return Ok(());
        }
        let Ok(target_info) = std::fs::metadata(&target) else { return Ok(()) };
        if target_info.is_dir() {
            return copy_tree(&target, dest, &target, true);
        }
        if target_info.is_file() {
            copy_file_into(&target, dest, mode_of(&target_info))?;
        }
        return Ok(());
    }
    if info.is_dir() {
        if std::fs::symlink_metadata(dest).is_ok_and(|current| !current.is_dir()) {
            remove(dest);
        }
        std::fs::create_dir_all(dest)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dest.join(entry.file_name()), root, dereference_external)?;
        }
        return Ok(());
    }
    if info.is_file() {
        copy_file_into(src, dest, mode_of(&info))?;
    }
    Ok(())
}

