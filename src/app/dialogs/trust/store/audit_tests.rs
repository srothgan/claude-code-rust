// SPDX-License-Identifier: Apache-2.0

use super::*;
use serde_json::json;

fn physical_key(path: &Path) -> String {
    let physical = path.canonicalize().unwrap().to_string_lossy().into_owned();
    if cfg!(windows) {
        physical.strip_prefix(r"\\?\").unwrap_or(&physical).replace('\\', "/")
    } else {
        physical
    }
}

fn aliases(path: &Path) -> (String, String) {
    let key = physical_key(path);
    #[cfg(windows)]
    {
        (key.replace('/', "\\").to_ascii_lowercase(), format!("{key}/"))
    }
    #[cfg(unix)]
    {
        let link = path.with_file_name("project link");
        std::os::unix::fs::symlink(path, &link).unwrap();
        (link.to_string_lossy().into_owned(), format!("{key}/"))
    }
}

#[test]
fn lookup_requires_boolean_approval_for_the_actual_project() {
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("Trust Case Project");
    std::fs::create_dir(&project).unwrap();
    let key = physical_key(&project);
    let (first, second) = aliases(&project);
    for approval in [json!(false), json!(null), json!("true"), json!(1), json!([]), json!({})] {
        let mut document = json!({"projects": {
            &first: {"hasTrustDialogAccepted": approval},
            &second: {"hasTrustDialogAccepted": false},
            "unrelated": {"hasTrustDialogAccepted": true}, "malformed-unrelated": 42
        }});
        let lookup = read_status(&document, &project);
        assert_eq!(lookup.project_key, key);
        assert!(!lookup.trusted, "{document}");
        document["projects"][&second]["hasTrustDialogAccepted"] = json!(true);
        assert!(read_status(&document, &project).trusted);
    }
    assert!(!read_status(&json!({"projects": {&first: {}}}), &project).trusted);
    assert!(!read_status(&json!({}), &project).trusted);
}

#[test]
fn serialized_keys_preserve_platform_roots_and_supported_aliases() {
    for (input, expected) in
        [("/Users/example/work/../project/", "/Users/example/project"), ("/../../", "/")]
    {
        assert_eq!(normalize_project_key_string(input), expected);
    }
    #[cfg(windows)]
    for (input, expected) in [
        (r"c:\work\project\", "C:/work/project"),
        (r"c:\work\demo\..\project\.\", "C:/work/project"),
        (r"c:\..\..\", "C:/"),
        (r"\\server\share\team\..\project\", "//server/share/project"),
        (r"\\server\share\..\..\", "//server/share"),
        (r"\\?\c:\work\project", "C:/work/project"),
        (r"\\?\UNC\server\share\project", "//server/share/project"),
    ] {
        assert_eq!(normalize_project_key_string(input), expected);
    }
    #[cfg(unix)]
    for key in ["/work/project ", r"/work/a\b", "/work/CaseProject"] {
        assert_eq!(normalize_project_key_string(key), key);
    }
}

#[test]
fn accepting_updates_all_matching_aliases_and_preserves_every_other_field() {
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("Trust Case Project");
    std::fs::create_dir(&project).unwrap();
    let key = physical_key(&project);
    let (first, second) = aliases(&project);
    let original = json!({"account": {"token-reference":"keep"},"projects":{
        &first:{"allowedTools":["git"],"hasTrustDialogAccepted":false},
        &second:{"mcpServers":{"source":"second"}},
        "unrelated":{"hasTrustDialogAccepted":false,"keep":[1,2]},"malformed-unrelated":42
    }});
    let mut expected = original.clone();
    expected["projects"][&first]["hasTrustDialogAccepted"] = json!(true);
    expected["projects"][&second]["hasTrustDialogAccepted"] = json!(true);
    let mut actual = original.clone();
    assert_eq!(set_trusted(&mut actual, &project).unwrap(), key);
    assert_eq!(actual, expected);
    let path = fixture.path().join("preferences.json");
    std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
    assert_eq!(accept_at(&path, &project).unwrap(), key);
    assert_eq!(read_document(&path).unwrap(), expected);
    let mut fresh = json!({"sentinel":7});
    assert_eq!(set_trusted(&mut fresh, &project).unwrap(), key);
    assert_eq!(fresh, json!({"sentinel":7,"projects":{key:{"hasTrustDialogAccepted":true}}}));
}

#[test]
fn malformed_matching_alias_refuses_all_changes_and_recovers_after_repair() {
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("Trust Case Project");
    std::fs::create_dir(&project).unwrap();
    let key = physical_key(&project);
    let (a, b) = aliases(&project);
    let (first, second) = if a < b { (a, b) } else { (b, a) };
    let path = fixture.path().join("preferences.json");
    for malformed in [json!(null), json!(42), json!([])] {
        let original = json!({"account":"keep","projects":{
            &first:{"hasTrustDialogAccepted":false,"source":"first"},
            &second:malformed,"unrelated":42
        }});
        let mut actual = original.clone();
        assert!(set_trusted(&mut actual, &project).is_err());
        assert_eq!(actual, original);
        let bytes = serde_json::to_vec(&original).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(accept_at(&path, &project).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        actual["projects"][&second] = json!({"source":"repaired"});
        std::fs::write(&path, serde_json::to_vec(&actual).unwrap()).unwrap();
        let mut expected = actual;
        expected["projects"][&first]["hasTrustDialogAccepted"] = json!(true);
        expected["projects"][&second]["hasTrustDialogAccepted"] = json!(true);
        assert_eq!(accept_at(&path, &project).unwrap(), key);
        assert_eq!(read_document(&path).unwrap(), expected);
    }
}

#[cfg(unix)]
#[test]
fn distinct_real_unix_directories_never_inherit_or_overwrite_trust() {
    let fixture = tempfile::tempdir().unwrap();
    for (first, second) in [("project", "project "), ("a/b", r"a\b")] {
        let first = fixture.path().join(first);
        let second = fixture.path().join(second);
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        assert_ne!(first.canonicalize().unwrap(), second.canonicalize().unwrap());
        let first_key = physical_key(&first);
        let second_key = physical_key(&second);
        let mut document = json!({"projects":{
            &first_key:{"hasTrustDialogAccepted":true,"owner":"first"},
            &second_key:{"hasTrustDialogAccepted":false,"owner":"second"}
        }});
        let mut expected = document.clone();
        assert!(
            !read_status(&document, &second).trusted,
            "distinct directories share trust: {first_key:?}, {second_key:?}"
        );
        assert_eq!(set_trusted(&mut document, &second).unwrap(), second_key);
        expected["projects"][&second_key]["hasTrustDialogAccepted"] = json!(true);
        assert_eq!(document, expected);
    }
    // A parent component after a symlink follows the physical directory, not
    // the text spelling of the link's parent.
    let nested = fixture.path().join("physical/nested");
    let actual = fixture.path().join("physical/project");
    let lexical = fixture.path().join("project");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir(&actual).unwrap();
    let link = fixture.path().join("linked");
    std::os::unix::fs::symlink(&nested, &link).unwrap();
    let stored = link.join("../project").to_string_lossy().into_owned();
    let mut document =
        json!({"projects":{&stored:{"hasTrustDialogAccepted":true,"owner":"physical"}}});
    assert!(read_status(&document, &actual).trusted);
    assert!(!read_status(&document, &lexical).trusted);
    let mut expected = document.clone();
    let key = physical_key(&lexical);
    expected["projects"][&key] = json!({"hasTrustDialogAccepted":true});
    assert_eq!(set_trusted(&mut document, &lexical).unwrap(), key);
    assert_eq!(document, expected);
}

#[test]
fn interleaved_acceptances_preserve_both_projects_after_retry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");
    let a = dir.path().join("alpha");
    let b = dir.path().join("beta");
    let other_path = path.clone();
    let other_root = b.clone();
    let second = std::rc::Rc::new(std::cell::RefCell::new(None));
    let outcome = second.clone();
    crate::support::json_file::with_before_replacement(
        &path,
        move || {
            *outcome.borrow_mut() = Some(accept_at(&other_path, &other_root));
        },
        || accept_at(&path, &a),
    )
    .unwrap();
    if second.borrow_mut().take().unwrap().is_err() {
        accept_at(&path, &b).unwrap();
    }
    let saved = read_document(&path).unwrap();
    assert!(read_status(&saved, &a).trusted);
    assert!(read_status(&saved, &b).trusted);
}

#[test]
fn trust_conflict_and_replacement_failure_leave_the_document_retryable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");
    let project = dir.path().join("project");
    std::fs::write(&path, "{}").unwrap();
    let other = path.clone();
    let external = br#"{"other":{"saved":42}}"#;
    let result = crate::support::json_file::with_before_replacement(
        &path,
        move || {
            std::fs::write(other, external).unwrap();
        },
        || accept_at(&path, &project),
    );
    assert!(result.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), external);
    crate::support::json_file::with_replacement_failure(&path, || {
        assert!(accept_at(&path, &project).is_err());
    });
    assert_eq!(std::fs::read(&path).unwrap(), external);
    accept_at(&path, &project).unwrap();
    let saved = read_document(&path).unwrap();
    assert!(read_status(&saved, &project).trusted);
    assert_eq!(saved["other"]["saved"], 42);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn non_regular_trust_file_cannot_authorize_or_receive_an_acceptance() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");
    std::fs::create_dir(&path).unwrap();
    assert!(read_document(&path).is_err());
    assert!(accept_at(&path, dir.path()).is_err());
    assert!(path.is_dir());
}

#[cfg(any(unix, windows))]
#[test]
fn trust_does_not_follow_or_replace_a_symlink_even_after_staging() {
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as link;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".claude.json");
    let target = dir.path().join("external.json");
    std::fs::write(&target, "{}").unwrap();
    if let Err(error) = link(&target, &path) {
        #[cfg(windows)]
        if error.raw_os_error() == Some(1314) {
            eprintln!("Windows requires symbolic-link creation privileges for this fixture.");
            return;
        }
        panic!("cannot create symbolic-link fixture: {error}");
    }
    assert!(read_document(&path).is_err());
    assert!(accept_at(&path, dir.path()).is_err());
    assert!(path.is_symlink());
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, "{}").unwrap();
    let other = path.clone();
    let destination = target.clone();
    let saved = crate::support::json_file::with_before_replacement(
        &path,
        move || {
            std::fs::remove_file(&other).unwrap();
            link(destination, other).unwrap();
        },
        || accept_at(&path, dir.path()),
    );
    assert!(saved.is_err());
    assert!(path.is_symlink());
    assert_eq!(std::fs::read(&target).unwrap(), b"{}");
}
