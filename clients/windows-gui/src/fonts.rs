//! IBM Plex Sans Arabic, embedded (unmodified WOFF2, SIL OFL 1.1; see
//! `fonts/README.md`). The native island loads it into DirectWrite; the
//! pages get `@font-face` rules limited to Arabic code points, so Latin
//! stays in Segoe UI Variable.

/// The family name inside the files.
pub const FAMILY: &str = "IBM Plex Sans Arabic";

/// (CSS weight, WOFF2 bytes).
pub const FILES: [(u16, &[u8]); 3] = [
    (400, include_bytes!("../fonts/IBMPlexSansArabic-Regular.woff2")),
    (500, include_bytes!("../fonts/IBMPlexSansArabic-Medium.woff2")),
    (600, include_bytes!("../fonts/IBMPlexSansArabic-SemiBold.woff2")),
];

/// Arabic, Arabic Supplement, Extended-B and -A, Presentation Forms A and B.
pub const ARABIC: [(u32, u32); 5] = [
    (0x0600, 0x06FF),
    (0x0750, 0x077F),
    (0x0870, 0x08FF),
    (0xFB50, 0xFDFF),
    (0xFE70, 0xFEFF),
];

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n =
            (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The `@font-face` rules for the pages.
pub fn css() -> String {
    let range = ARABIC
        .iter()
        .map(|(a, b)| format!("U+{a:04X}-{b:04X}"))
        .collect::<Vec<_>>()
        .join(",");
    FILES
        .iter()
        .map(|(w, bytes)| {
            format!(
                "@font-face{{font-family:\"{FAMILY}\";font-weight:{w};font-style:normal;font-display:block;\
                 unicode-range:{range};src:url(data:font/woff2;base64,{}) format(\"woff2\")}}",
                base64(bytes)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A script for every page load: adds the rules before the page draws.
pub fn init_script() -> String {
    format!(
        "(function(){{var s=document.createElement('style');s.id='ff-fonts';s.textContent={};\
         (document.head||document.documentElement).appendChild(s);}})();",
        serde_json::to_string(&css()).unwrap_or_else(|_| "\"\"".into())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (i, o) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn three_weights_of_real_woff2_limited_to_arabic() {
        for (_, b) in FILES {
            assert_eq!(&b[..4], b"wOF2", "a WOFF2 file");
        }
        let css = css();
        assert_eq!(css.matches("@font-face").count(), 3);
        assert!(css.contains("font-weight:500") && css.contains("U+0600-06FF") && css.contains("U+FE70-FEFF"));
        assert!(init_script().starts_with("(function(){"));
    }
}
