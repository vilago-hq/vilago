//! **Folders a child sees empty** (#1694, code review S16).
//!
//! Below Landlock ABI 9 a child can connect to any unix socket it can name,
//! granted or not. On a bare install the harness runs as a `systemctl
//! --user` service, so `/run/user/$UID/systemd/private` is the user's own
//! manager, and `systemd-run --user` through it starts a process outside
//! every sandbox. An empty tmpfs over `/run/user`, in a mount namespace of
//! the child's own, takes every such socket away, the session bus's too, as
//! `reauth` hides it from the login CLI.
//!
//! Between fork and exec, before Landlock (which refuses a mount once it
//! confines a thread), the child takes a mount namespace of its own: in the
//! user namespace it's already in, where it may (its own network
//! namespace's, [`crate::netns`]), and otherwise in one of its own, mapped
//! to itself. Its mounts are made private first, so nothing it mounts
//! reaches its parent's namespace.
//!
//! **Where the host refuses it**, nothing is hidden: [`here`] says why, and
//! [`crate::unenforced`] names the gap for [`RUN_USER`]. Docker's default
//! seccomp refuses the `unshare`, and Ubuntu's
//! `kernel.apparmor_restrict_unprivileged_userns` takes a new user
//! namespace's capabilities, so its mounts fail.

use std::ffi::CString;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// **The user's own runtime folders**: the session bus and `systemd
/// --user`'s private socket among them.
pub const RUN_USER: &str = "/run/user";

/// **Arms `cmd` to see each of `dirs` empty**, after its own network
/// namespace, where it has one, and before Landlock. Only syscalls on
/// memory made here run after the fork.
pub(crate) fn arm(cmd: &mut Command, dirs: Vec<CString>) {
    // SAFETY: getuid and getgid can't fail.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    // **Each as itself, never root**, as its network namespace maps it.
    let uid_map = format!("{uid} {uid} 1").into_bytes();
    let gid_map = format!("{gid} {gid} 1").into_bytes();
    unsafe {
        cmd.pre_exec(move || {
            if libc::unshare(libc::CLONE_NEWNS) != 0 {
                // No right to a mount namespace where it is: a user
                // namespace of its own first.
                if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                crate::netns::write_proc(c"/proc/self/setgroups", b"deny")?;
                crate::netns::write_proc(c"/proc/self/uid_map", &uid_map)?;
                crate::netns::write_proc(c"/proc/self/gid_map", &gid_map)?;
            }
            // Nothing mounted here goes back to the parent's namespace.
            if libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            for d in &dirs {
                if libc::mount(
                    c"none".as_ptr(),
                    d.as_ptr(),
                    c"tmpfs".as_ptr(),
                    libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
                    c"mode=0755".as_ptr().cast(),
                ) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// The folders of `dirs` that are there, as [`arm`] takes them.
pub(crate) fn there(dirs: &[std::path::PathBuf]) -> Vec<CString> {
    dirs.iter()
        .filter(|d| d.is_dir())
        .filter_map(|d| CString::new(d.as_os_str().as_encoded_bytes()).ok())
        .collect()
}

/// **Whether a child may see a folder empty here**, measured by starting
/// one that hides `/tmp`.
pub fn probe() -> Result<(), String> {
    let bin = ["/bin/true", "/usr/bin/true"]
        .into_iter()
        .find(|b| Path::new(b).exists())
        .unwrap_or("/bin/true");
    let mut cmd = Command::new(bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    arm(&mut cmd, vec![c"/tmp".to_owned()]);
    match cmd.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("a child that hid a folder ended: {s}")),
        Err(e) => Err(format!("a mount namespace of its own was refused: {e}")),
    }
}

/// [`probe`]'s answer, measured once a process.
pub fn here() -> &'static Result<(), String> {
    static HERE: OnceLock<Result<(), String>> = OnceLock::new();
    HERE.get_or_init(probe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{unenforced_with, Sandbox, ABI_RESOLVE_UNIX, MIN_ABI};

    /// What a child confined to `/usr` and `run_user` (its sockets dialled
    /// too), with `run_user` hidden or not, says of the manager's socket.
    fn says(run_user: &Path, hide: bool) -> String {
        let mut sb = Sandbox::new().ro("/usr").ro_with_sockets(run_user);
        if hide {
            sb = sb.hide(run_user);
        }
        let sb = sb.build().unwrap();
        let mut c = Command::new("/usr/bin/bash");
        c.arg("-c")
            .arg(
                r#"if [ -S "$1/1000/systemd/private" ]; then echo reachable; else echo hidden; fi"#,
            )
            .arg("bash")
            .arg(run_user)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        sb.confine(&mut c);
        let out = c.output().expect("spawn");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .trim()
        .to_string()
    }

    /// **Below ABI 9, a confined child can't reach the user's manager**
    /// (#1694), as near as a test gets: a folder standing in for
    /// `/run/user`, its `1000/systemd/private` a listening socket, granted
    /// with its sockets dialled -- as nothing below ABI 9 stops a connect --
    /// so only the hiding stands between them.
    #[test]
    fn below_abi_9_a_confined_child_cannot_reach_the_user_manager() {
        if !crate::landlock_for_tests() {
            return;
        }
        if let Err(why) = here() {
            eprintln!("skipping: no mount namespace of its own here: {why}");
            return;
        }
        let run_user = vilago_core::test_support::scratch("vilagosb-run-user");
        std::fs::create_dir_all(run_user.join("1000/systemd")).unwrap();
        let _manager =
            std::os::unix::net::UnixListener::bind(run_user.join("1000/systemd/private")).unwrap();
        assert_eq!(says(&run_user, false), "reachable", "the control");
        assert_eq!(says(&run_user, true), "hidden");
        let _ = std::fs::remove_dir_all(&run_user);
    }

    /// **Boot names the gap where `/run/user` can't be hidden** (#1694), and
    /// only below ABI 9, where nothing else stops a connect to it.
    #[test]
    fn boot_names_the_run_user_gap_where_it_cant_be_hidden() {
        let names = |abi: i64, open: bool| {
            unenforced_with(abi, open)
                .iter()
                .any(|g| g.contains("/run/user"))
        };
        assert!(names(MIN_ABI, true));
        assert!(!names(MIN_ABI, false), "hidden, or not there");
        assert!(!names(ABI_RESOLVE_UNIX, true), "ABI 9 refuses the connect");
    }
}
