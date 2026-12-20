// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the `svc.files.list`/`svc.files.count` visibility predicate
//! (RFC-0084 Phase 6) — deliberately a pure function over a NAME, so it can be
//! host-tested. `effect_host.rs` is `#![cfg]`-gated to the RISC-V OS target and
//! nothing in it can be exercised on the host; a filter that decides what a
//! file manager shows is not something to leave to a boot log.
//!
//! ONE predicate, shared by both methods. A counter that says "7 objects" over
//! 3 visible rows is a lie that survives review, and the only structural way
//! to prevent it is to make the two calls physically unable to disagree.
//!
//! OWNERS: @ui
//! STATUS: Functional (RFC-0084 Phase 6)
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (`cargo test -p app-host`)

extern crate alloc;

/// Is this entry visible under the active filter?
///
/// - `query`: case-insensitive substring of the name (blanks around it ignored); `""` matches
///   everything — the platform's one fold, the DSL's `matches` (RFC-0133).
///   ASCII-folded on purpose — there is no locale-aware casing available here,
///   and a half-correct Unicode fold would be worse than an honest ASCII one
///   (a German user searching "Ü" gets an exact match, not a wrong one).
/// - `show_hidden`: admit dot-files.
///
/// Allocation-free: this is called once per entry per listing, so a large
/// directory costs no heap work.
#[must_use]
pub(crate) fn name_visible(name: &str, query: &str, show_hidden: bool) -> bool {
    if !show_hidden && name.starts_with('.') {
        return false;
    }
    nexus_dsl_runtime::text_matches(name, query)
}

/// The listing's whole filter — the name query, the dot-files, the kind (RFC-0084 Phase 6,
/// RFC-0133). `files.list` and `files.count` take the SAME one, so the count can never disagree
/// with the rows.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ListFilter<'a> {
    pub(crate) query: &'a str,
    pub(crate) show_hidden: bool,
    pub(crate) kind: &'a str,
}

impl ListFilter<'_> {
    /// Does the entry `name` (a folder when `is_dir`) pass the filter?
    #[must_use]
    pub(crate) fn admits(&self, name: &str, is_dir: bool) -> bool {
        name_visible(name, self.query, self.show_hidden) && kind_matches(self.kind, is_dir, name)
    }
}

/// Does an entry belong to the kind filter `kind` (RFC-0133: `files.list`/`files.count`'s
/// trailing argument)? `""` admits all; `"dir"` folders; `"image"`, `"video"`, `"audio"`,
/// `"doc"` files of that class (`nexus_mime_icons::class_for_file_name`); an unknown token
/// admits nothing (fail-closed: a typo shows an empty list, not everything).
#[must_use]
pub(crate) fn kind_matches(kind: &str, is_dir: bool, name: &str) -> bool {
    match kind {
        "" => true,
        "dir" => is_dir,
        _ if is_dir => false,
        "image" | "video" | "audio" | "doc" => {
            nexus_mime_icons::class_for_file_name(name).token() == kind
        }
        _ => false,
    }
}

/// Is this the name of a picture file the system shows (RFC-0123: PNG and JPEG)? By its
/// extension alone, ASCII case ignored — whether the bytes ARE a picture is the decoder's
/// answer, never the name's.
#[must_use]
pub(crate) fn is_picture(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else { return false };
    !stem.is_empty() && ["png", "jpg", "jpeg"].iter().any(|known| ext.eq_ignore_ascii_case(known))
}

/// The path of the entry `name` in the folder `dir` (`""` for a name that already carries
/// its folder, as the aggregates' names do).
#[must_use]
pub(crate) fn path_in(dir: &str, name: &str) -> alloc::string::String {
    let mut path = alloc::string::String::from(dir.trim_end_matches('/'));
    path.push('/');
    path.push_str(name);
    path
}

/// Does an installed app match the search query (`svc.bundlemgr.enumerate(query)`,
/// TASK-0067B)? Its label OR its id contains the query (the same ASCII-folded substring
/// rule as file names); `""` matches every app. The registry wire carries no query, so the
/// binding applies it to the registry's answer — a page never filters.
#[must_use]
pub(crate) fn app_matches(id: &str, label: &str, query: &str) -> bool {
    name_visible(label, query, true) || name_visible(id, query, true)
}

#[cfg(test)]
mod tests {
    use super::{app_matches, is_picture, kind_matches, name_visible, path_in, ListFilter};

    #[test]
    fn a_picture_is_named_by_its_extension_and_found_by_its_path() {
        for name in ["a.png", "IMG_4521.JPG", "x.y.jpeg", "Bilder/Screenshots/shot (2).png"] {
            assert!(is_picture(name), "{name}");
        }
        for name in ["png", ".png", "a.gif", "a.png.txt", "a.jpg/", "movie.mp4", ""] {
            assert!(!is_picture(name), "{name}");
        }
        assert_eq!(path_in("/", "a.png"), "/a.png");
        assert_eq!(path_in("/Bilder", "a.png"), "/Bilder/a.png");
        assert_eq!(path_in("/Bilder/", "a.png"), "/Bilder/a.png");
        assert_eq!(path_in("", "Bilder/a.png"), "/Bilder/a.png");
    }

    #[test]
    fn apps_match_by_label_or_id_ignoring_ascii_case() {
        assert!(app_matches("settings", "Einstellungen", ""), "empty query = every app");
        assert!(app_matches("settings", "Einstellungen", "einst"), "label");
        assert!(app_matches("settings", "Einstellungen", "SETT"), "id");
        assert!(!app_matches("settings", "Einstellungen", "rechner"));
    }

    #[test]
    fn an_empty_query_matches_everything_visible() {
        assert!(name_visible("IMG_4521.jpg", "", false));
        assert!(name_visible("Bilder", "", false));
    }

    #[test]
    fn dot_files_need_show_hidden() {
        assert!(!name_visible(".metadata_cache", "", false));
        assert!(name_visible(".metadata_cache", "", true));
        // A dot INSIDE the name is not a hidden file.
        assert!(name_visible("IMG_4521.jpg", "", false));
    }

    #[test]
    fn the_query_is_a_case_insensitive_substring() {
        assert!(name_visible("IMG_4521.jpg", "img", false));
        assert!(name_visible("IMG_4521.jpg", "4521", false));
        assert!(name_visible("IMG_4521.jpg", ".JPG", false));
        assert!(!name_visible("IMG_4521.jpg", "png", false));
    }

    #[test]
    fn a_query_longer_than_the_name_cannot_match() {
        // `windows()` panics on a zero-length slice and yields nothing when the
        // needle is longer — the explicit guard keeps both cases honest.
        assert!(!name_visible("a.txt", "a-much-longer-query", false));
    }

    #[test]
    fn hidden_and_query_compose_rather_than_override() {
        // A dot-file matching the query still stays hidden until asked for.
        assert!(!name_visible(".thumbnails", "thumb", false));
        assert!(name_visible(".thumbnails", "thumb", true));
    }

    #[test]
    fn non_ascii_names_match_exactly_not_case_folded() {
        // Documented limit: the fold is ASCII, so "Ü" matches "Ü" but not "ü".
        assert!(name_visible("Übersicht.txt", "Über", false));
        assert!(!name_visible("Übersicht.txt", "über", false));
        // The ASCII part of a mixed name still folds.
        assert!(name_visible("Übersicht.TXT", ".txt", false));
    }

    #[test]
    fn the_kind_filter_admits_its_class_and_folders_only_for_dir() {
        assert!(kind_matches("", true, "Fotos") && kind_matches("", false, "a.zip"));
        assert!(kind_matches("dir", true, "Fotos") && !kind_matches("dir", false, "a.png"));
        assert!(kind_matches("image", false, "a.JPG") && !kind_matches("image", true, "x.png"));
        assert!(kind_matches("doc", false, "Brief.pdf") && !kind_matches("doc", false, "a.zip"));
        assert!(kind_matches("video", false, "a.mkv") && kind_matches("audio", false, "a.mp3"));
    }

    #[test]
    fn test_reject_an_unknown_kind_admits_nothing() {
        assert!(!kind_matches("images", false, "a.png"));
        assert!(!kind_matches("other", false, "a.zip"), "`other` is no filter token");
    }

    #[test]
    fn the_list_filter_is_query_and_hidden_and_kind() {
        let f = ListFilter { query: "brief", show_hidden: false, kind: "doc" };
        assert!(f.admits("Brief an Oma.pdf", false));
        assert!(!f.admits("Brief.png", false));
        assert!(!f.admits(".brief.txt", false));
    }
}
