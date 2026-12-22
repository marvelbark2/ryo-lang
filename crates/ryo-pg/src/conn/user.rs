//! The operating system's user, for a URL that names none.

/// The name of the effective user of this process, as libpq takes it.
///
/// The user database is behind a C function that safe code cannot call. On
/// most Linux systems the file `/etc/passwd` has the name. Where it does not
/// (macOS keeps its users elsewhere, and so do machines with a directory
/// service), the system's `id` is asked, once, when the program starts. The
/// variable `USER` is not read: `sudo`, `su` and containers leave it wrong or
/// unset.
#[cfg(unix)]
pub(super) fn current() -> Option<Box<str>> {
    let uid = rustix::process::geteuid().as_raw();
    std::fs::read("/etc/passwd")
        .ok()
        .and_then(|file| name_in(&file, uid))
        .or_else(from_id)
}

#[cfg(unix)]
fn name_in(passwd: &[u8], uid: u32) -> Option<Box<str>> {
    passwd.split(|byte| *byte == b'\n').find_map(|line| {
        let mut fields = std::str::from_utf8(line).ok()?.split(':');
        let name = fields.next().filter(|name| !name.is_empty())?;
        // name:password:uid:…
        let id = fields.nth(1)?;
        (id.parse() == Ok(uid)).then(|| name.into())
    })
}

#[cfg(unix)]
fn from_id() -> Option<Box<str>> {
    let output = std::process::Command::new("/usr/bin/id")
        .arg("-un")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim_end_matches('\n');
    (!name.is_empty()).then(|| name.into())
}

#[cfg(not(unix))]
pub(super) fn current() -> Option<Box<str>> {
    std::env::var("USERNAME")
        .ok()
        .filter(|name| !name.is_empty())
        .map(Into::into)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_user_is_found_by_number() {
        let file = b"root:x:0:0:root:/:/bin/sh\n\
            # a comment\n\
            :x:7:7::/:/bin/false\n\
            app:x:1000:1000::/srv/app:/bin/sh\n\
            again:x:1000:1000::/srv/app:/bin/sh";
        assert_eq!(name_in(file, 0).as_deref(), Some("root"));
        assert_eq!(name_in(file, 1000).as_deref(), Some("app"));
        assert_eq!(name_in(file, 7), None);
        assert_eq!(name_in(file, 100), None);
        assert_eq!(name_in(b"", 0), None);
    }

    /// Both ways agree wherever `id` is there to ask.
    #[test]
    fn the_file_and_the_command_agree() {
        if let (Some(name), Some(asked)) = (current(), from_id()) {
            assert_eq!(name, asked);
        }
    }
}
