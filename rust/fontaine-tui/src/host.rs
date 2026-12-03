//! The name of the machine the session runs on.

use std::sync::LazyLock;

/// The computer name: the hostname on Unix, `COMPUTERNAME` elsewhere. `None` when it cannot be
/// read or is empty.
pub(crate) fn computer_name() -> Option<&'static str> {
    static NAME: LazyLock<Option<String>> = LazyLock::new(read);
    NAME.as_deref()
}

#[cfg(unix)]
fn read() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for `buf.len()` bytes, which is what gethostname is told.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|b| *b == 0)?;
    String::from_utf8(buf[..end].to_vec())
        .ok()
        .filter(|host| !host.is_empty())
}

#[cfg(not(unix))]
fn read() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|host| !host.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reading_the_computer_name_does_not_panic() {
        let _ = super::computer_name();
    }
}
