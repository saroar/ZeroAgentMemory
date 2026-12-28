//! Validate the original spelling, before Windows can normalize names or devices.
//! Pure string checks also run in the Unix test suite.

pub(super) fn supported(path: &str) -> bool {
    let path = if let Some(verbatim) = path.strip_prefix(r"\\?\") {
        if verbatim.contains('/') {
            return false;
        }
        verbatim
    } else {
        path
    };
    let [drive, b':', b'\\' | b'/', ..] = path.as_bytes() else {
        return false;
    };
    drive.is_ascii_alphabetic() && path[3..].split(['\\', '/']).all(component)
}

fn component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.chars().any(|c| c < ' ' || r#"<>:"|?*"#.contains(c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|tail| tail.chars().count() == 1 && "0123456789¹²³".contains(tail))
}

#[cfg(test)]
mod tests {
    use super::supported;

    #[test]
    fn local_drive_paths_only() {
        for path in [
            r"C:\Users\test\store",
            r"\\?\D:\private files\メモ.db",
            "e:/notes/.store",
        ] {
            assert!(supported(path), "{path:?}");
        }
        for path in [
            r"C:\",
            r"\\server\share\x",
            r"\\?\UNC\server\share\x",
            r"\\.\C:\file",
            r"\\?\C:/ambiguous",
            r"C:relative",
            r"C:\dir\..\file",
            r"C:\.\file",
            r"C:\notes:stream",
            r"C:\notes. ",
            r"C:\notes.",
            r"C:\Nul.txt",
            r"C:\Com¹",
            r"C:\LPT9 .log",
            r"C:\conout$",
            r"C:\notes\\file",
            "C:/bad\0name",
            r"C:\bad*\name",
            r"C:\bad<name",
            "é:/file",
        ] {
            assert!(!supported(path), "{path:?}");
        }
    }
}
