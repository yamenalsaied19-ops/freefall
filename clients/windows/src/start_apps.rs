//! Start menu apps: Microsoft Store (UWP/MSIX) apps have no program on the
//! PATH or in App Paths, so `open "Clipchamp"` (Photos, WhatsApp, ...) is
//! started through the Start menu's own list, `shell:AppsFolder\<id>`.
//! This file is the matching, tested everywhere; win/start_apps.rs lists
//! the apps and starts one on Windows.

/// One Start menu entry: its display name and its AppsFolder parsing name
/// (an AppUserModelID such as `Clipchamp.Clipchamp_yxz26nhyzhsrt!App`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartApp {
    pub name: String,
    pub id: String,
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Words a Start name may add around the app's own name.
const VENDOR: [&str; 2] = ["microsoft", "windows"];

/// The entry `query` names, or None. Exact name first, then the name
/// without a vendor word ("Microsoft Clipchamp"), then a name that starts
/// with the query as a whole word; ties go to the shortest name, so
/// "Photos" is never "Photos Legacy". Never a guess from a fragment.
pub fn best_match<'a>(apps: &'a [StartApp], query: &str) -> Option<&'a StartApp> {
    let q = norm(query.trim().trim_end_matches(".exe"));
    if q.is_empty() {
        return None;
    }
    let bare = |n: &str| {
        let n = norm(n);
        let words: Vec<&str> = n.split(' ').filter(|w| !VENDOR.contains(w)).collect();
        words.join(" ")
    };
    let mut ranked: Vec<(u8, usize, &StartApp)> = apps
        .iter()
        .filter(|a| !a.id.is_empty())
        .filter_map(|a| {
            let n = norm(&a.name);
            let rank = if n == q {
                0
            } else if bare(&a.name) == q {
                1
            } else if n.starts_with(&format!("{q} ")) || bare(&a.name).starts_with(&format!("{q} ")) {
                2
            } else {
                return None;
            };
            Some((rank, n.len(), a))
        })
        .collect();
    ranked.sort_by_key(|(r, len, _)| (*r, *len));
    ranked.first().map(|(_, _, a)| *a)
}

/// The shell path that starts `id` (an AppUserModelID or a Start entry's
/// parsing name). None for anything that is not a plain id: never a path
/// with arguments or a second command.
pub fn apps_folder_path(id: &str) -> Option<String> {
    let ok = !id.is_empty()
        && id.len() <= 512
        && !id.contains(['"', '\n', '\r', '\0'])
        && !id.starts_with(['-', '/'])
        && !id.contains("..");
    ok.then(|| format!("shell:AppsFolder\\{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps() -> Vec<StartApp> {
        [
            ("Microsoft Clipchamp", "Clipchamp.Clipchamp_yxz26nhyzhsrt!App"),
            ("Photos", "Microsoft.Windows.Photos_8wekyb3d8bbwe!App"),
            ("Photos Legacy", "Microsoft.PhotosLegacy_8wekyb3d8bbwe!App"),
            ("WhatsApp", "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"),
            ("Microsoft Edge", "MSEdge"),
            ("Notepad", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            ("Broken", ""),
        ]
        .into_iter()
        .map(|(n, i)| StartApp {
            name: n.into(),
            id: i.into(),
        })
        .collect()
    }

    #[test]
    fn store_apps_are_found_by_the_name_people_say() {
        let a = apps();
        let id = |q: &str| best_match(&a, q).map(|x| x.id.as_str());
        assert_eq!(id("Clipchamp"), Some("Clipchamp.Clipchamp_yxz26nhyzhsrt!App"));
        assert_eq!(id("clipchamp.exe"), Some("Clipchamp.Clipchamp_yxz26nhyzhsrt!App"));
        assert_eq!(id("Photos"), Some("Microsoft.Windows.Photos_8wekyb3d8bbwe!App"));
        assert_eq!(id("whatsapp"), Some("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"));
        assert_eq!(id("Edge"), Some("MSEdge"));
        assert_eq!(id("Photo"), None, "never a guess from a fragment");
        assert_eq!(id("Broken"), None);
        assert_eq!(id(""), None);
    }

    #[test]
    fn only_a_plain_id_becomes_a_shell_path() {
        assert_eq!(
            apps_folder_path("Clipchamp.Clipchamp_yxz26nhyzhsrt!App").as_deref(),
            Some("shell:AppsFolder\\Clipchamp.Clipchamp_yxz26nhyzhsrt!App")
        );
        assert!(apps_folder_path("x\" /c calc").is_none());
        assert!(apps_folder_path("..\\..\\cmd").is_none());
        assert!(apps_folder_path("").is_none());
    }
}
