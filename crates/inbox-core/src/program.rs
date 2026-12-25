//! Whether an attached file runs something when it's opened: a program, an installer, a script or
//! a disk image. "invoice.pdf.exe" is the oldest trick there is, so such a file is told for what
//! it is and never opened from mail; Save… still keeps it for whoever does want it.

/// The words of a file's name after its last dot, small, and the name before it.
fn split(name: &str) -> (&str, String) {
    let name = name.trim().trim_end_matches(['.', ' ']);
    match name.rsplit_once('.') {
        Some((stem, ext)) => (stem, ext.trim().to_ascii_lowercase()),
        None => (name, String::new()),
    }
}

/// What it is, in a word ("program", "installer", "script", "disk image"), when opening it would
/// run something; None for any other file. By its name's ending, else (a name without one) by the
/// type it was sent as; `detected` is what its bytes were found to be, once they're here.
pub fn program(name: &str, mime: &str, detected: Option<&str>) -> Option<&'static str> {
    let (_, ext) = split(name);
    let by_name = match ext.as_str() {
        "exe" | "scr" | "com" | "pif" | "cpl" | "gadget" | "app" | "jar" | "apk" | "ipa" | "appimage" | "lnk" | "action" | "workflow" | "prefpane" | "kext" | "jnlp" | "saver" | "msc" | "chm" | "application" | "appref-ms" => Some("program"),
        "msi" | "msix" | "msp" | "appx" | "appxbundle" | "msixbundle" | "appinstaller" | "pkg" | "mpkg" | "deb" | "rpm" | "mobileconfig" => Some("installer"),
        "bat" | "cmd" | "js" | "jse" | "vbs" | "vbe" | "wsf" | "wsh" | "ps1" | "psm1" | "hta" | "reg" | "sh" | "bash" | "zsh" | "csh" | "command" | "tool" | "terminal" | "scpt" | "scptd" | "applescript" | "osax" | "py" | "pyw" | "vb" | "ws" | "sct" | "inf" => Some("script"),
        "dmg" | "iso" | "img" | "vhd" | "vhdx" | "sparseimage" | "sparsebundle" => Some("disk image"),
        _ => None,
    };
    if by_name.is_some() {
        return by_name;
    }
    if detected == Some("application/x-executable") {
        return Some("program");
    }
    if !ext.is_empty() {
        return None;
    }
    let mime = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match mime.as_str() {
        "application/x-msdownload" | "application/x-dosexec" | "application/x-executable" | "application/x-msdos-program" | "application/x-mach-binary" | "application/vnd.microsoft.portable-executable" | "application/java-archive" => Some("program"),
        "application/x-msi" | "application/vnd.apple.installer+xml" => Some("installer"),
        "application/x-sh" | "application/hta" => Some("script"),
        "application/x-apple-diskimage" | "application/x-iso9660-image" => Some("disk image"),
        _ => None,
    }
}

/// Whether a file's first bytes are a program's, whatever it's called and was sent as: Windows', a
/// Mac's (either way round, for one processor or several) or Linux's.
pub fn runs(head: &[u8]) -> bool {
    // Words can begin with "MZ"; a program has a zero among its first bytes.
    head.starts_with(b"MZ") && head.iter().take(512).any(|b| *b == 0)
        || [[0x7F, b'E', b'L', b'F'], [0xCF, 0xFA, 0xED, 0xFE], [0xCE, 0xFA, 0xED, 0xFE], [0xFE, 0xED, 0xFA, 0xCF], [0xFE, 0xED, 0xFA, 0xCE], [0xCA, 0xFE, 0xBA, 0xBE], [0xCA, 0xFE, 0xBA, 0xBF]].iter().any(|m| head.starts_with(m))
}

/// Whether a program's name makes it look like something to read ("invoice.pdf.exe").
pub fn poses(name: &str) -> bool {
    const READ: &[&str] = &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "txt", "csv", "pages", "numbers", "key", "odt", "jpg", "jpeg", "png", "gif", "heic", "webp", "mp3", "mp4", "mov", "wav", "zip"];
    let (stem, ext) = split(name);
    // The name itself says document while its bytes don't, or says it just before its real ending.
    READ.contains(&ext.as_str()) || READ.contains(&split(stem).1.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_runs_is_told_and_what_reads_is_left_alone() {
        for (name, is) in [("invoice.pdf.exe", "program"), ("Photos.SCR", "program"), ("setup.msi", "installer"), ("scan.pdf.js", "script"), ("Zoom.dmg", "disk image"), ("invoice.pdf      .exe ", "program"), ("update.command", "script"), ("start.jnlp", "program"), ("Clouds.saver", "program"), ("disk.sparseimage", "disk image")] {
            assert_eq!(program(name, "application/octet-stream", None), Some(is), "{name}");
        }
        for name in ["invoice.pdf", "notes.txt", "budget.xlsx", "archive.zip", "photo.jpg", "invite.ics", "README", "export.json", "letter.exe.pdf"] {
            assert_eq!(program(name, "application/octet-stream", None), None, "{name}");
        }
        // A sender's program type on a named document is a careless sender's, not a program.
        assert_eq!(program("invoice.pdf", "application/x-msdownload", None), None);
        assert_eq!(program("invoice", "application/x-msdownload", None), Some("program"));
        // Its bytes say program, whatever its name says.
        assert_eq!(program("invoice.pdf", "application/pdf", Some("application/x-executable")), Some("program"));
    }

    #[test]
    fn a_programs_first_bytes_give_it_away() {
        assert!(runs(b"MZ\x90\0\x03\0\0\0") && runs(b"\x7FELF\x02\x01") && runs(b"\xCF\xFA\xED\xFE\x07"));
        assert!(!runs(b"%PDF-1.7\n") && !runs(b"MZ Motors, invoice 12\n") && !runs(b"PK\x03\x04") && !runs(b""));
    }

    #[test]
    fn a_program_that_looks_like_a_document_poses() {
        assert!(poses("invoice.pdf.exe") && poses("holiday.jpg .scr") && poses("invoice.pdf"));
        assert!(!poses("setup.exe") && !poses("Zoom 6.2.dmg") && !poses("build.sh"));
    }
}
