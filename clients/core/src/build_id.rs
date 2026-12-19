//! The build id: one hash of the engine's Python package (`src/freefall`),
//! so the app and the engine can prove they come from the same source.
//!
//! The app computes it at compile time (the GUI's build script includes
//! this file) and the engine computes it from its own installed package
//! (`freefall/build_id.py`, the same algorithm). Equal ids mean the same
//! files byte for byte.
//!
//! Algorithm: every file under the package, except `__pycache__` folders and
//! `.pyc` / `.pyo` files, sorted by its path relative to the package with
//! `/` separators (byte order). Each file's bytes with CRLF turned into LF
//! (a Windows checkout and a Linux one give the same id), then SHA-256 over,
//! for each file: `"F\0" + path + "\0" + length as 8 bytes little endian +
//! contents`. The id is the first 12 hex digits.
//!
//! Uses std and `crate::sha256` only, so a build script can include it.

use std::path::Path;

/// Hex digits in a build id.
pub const LEN: usize = 12;

fn skipped(name: &str, is_dir: bool) -> bool {
    if is_dir {
        name == "__pycache__"
    } else {
        name.ends_with(".pyc") || name.ends_with(".pyo")
    }
}

fn collect(dir: &Path, rel: &str, out: &mut Vec<(String, std::path::PathBuf)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type()?;
        let path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if kind.is_dir() {
            if !skipped(&name, true) {
                collect(&entry.path(), &path, out)?;
            }
        } else if kind.is_file() && !skipped(&name, false) {
            out.push((path, entry.path()));
        }
    }
    Ok(())
}

/// The bytes with every CRLF turned into LF.
fn lf(bytes: Vec<u8>) -> Vec<u8> {
    if !bytes.windows(2).any(|w| w == b"\r\n") {
        return bytes;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// The build id of the package folder `pkg` (`src/freefall`).
pub fn of_package(pkg: &Path) -> std::io::Result<String> {
    let mut files = Vec::new();
    collect(pkg, "", &mut files)?;
    files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut data = Vec::new();
    for (rel, path) in &files {
        let bytes = lf(std::fs::read(path)?);
        data.extend_from_slice(b"F\0");
        data.extend_from_slice(rel.as_bytes());
        data.push(0);
        data.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        data.extend_from_slice(&bytes);
    }
    let digest = crate::sha256::sha256(&data);
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect::<String>()[..LEN].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same tree and id as tests/test_build_id.py: both sides must agree.
    #[test]
    fn the_shared_test_vector() {
        let dir = std::env::temp_dir().join(format!("ff-build-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(dir.join("__pycache__")).unwrap();
        std::fs::write(dir.join("a.py"), b"print(1)\n").unwrap();
        std::fs::write(dir.join("sub").join("b.txt"), "x \u{0628}".as_bytes()).unwrap();
        std::fs::write(dir.join("__pycache__").join("c.pyc"), b"junk").unwrap();
        std::fs::write(dir.join("d.pyc"), b"junk").unwrap();
        let id = of_package(&dir).unwrap();
        assert_eq!(id.len(), LEN);
        assert_eq!(id, VECTOR);
        // Bytecode does not count; a changed source file does.
        std::fs::write(dir.join("d.pyc"), b"other").unwrap();
        assert_eq!(of_package(&dir).unwrap(), VECTOR);
        // A Windows checkout (CRLF) has the same id as a Linux one (LF).
        std::fs::write(dir.join("a.py"), b"print(1)\r\n").unwrap();
        assert_eq!(of_package(&dir).unwrap(), VECTOR);
        std::fs::write(dir.join("a.py"), b"print(2)\n").unwrap();
        assert_ne!(of_package(&dir).unwrap(), VECTOR);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const VECTOR: &str = "dca5e3de58df";
}
