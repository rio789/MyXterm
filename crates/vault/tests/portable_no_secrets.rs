//! APP-101: a portable folder never holds a secret. A credential with a fixture secret is saved through the real
//! credential store into a portable layout (`data/config/jettyterm.sqlite3`, as the app does), then every byte under
//! `data/` is scanned for the secret in the encodings a careless writer could use.

use jettyterm_paths::{Layout, MARKER, Os, Probe};
use jettyterm_vault::{Credential, CredentialStore, Kind, MemoryStore, Secret, SecretStore};
use std::path::{Path, PathBuf};

const FIXTURE_SECRET: &str = "fixture-S3cr3t-portable-7f1c9a";

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).expect("read_dir").flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn a_saved_password_never_reaches_the_portable_data_folder() {
    let t = tempfile::tempdir().expect("tempdir");
    let stick = t.path().join("USB Stick ü").join("MyXterm");
    std::fs::create_dir_all(&stick).expect("mkdir");
    std::fs::write(stick.join(MARKER), b"").expect("marker");
    let layout = Layout::resolve(&Probe {
        os: Os::current(),
        exe: Some(stick.join("myxterm")),
        var: &|_| None,
        package: None,
    });
    assert!(layout.is_portable());
    let root = layout.portable_root().expect("portable root").to_path_buf();
    let cfg = layout.config_dir().expect("config dir");

    let keychain = MemoryStore::default();
    let mut store =
        CredentialStore::load(cfg.join(jettyterm_paths::profile_db::FILE_NAME), &keychain)
            .expect("load");
    let mut cred = Credential::new("Lab admin (fixture)", Kind::Password);
    cred.username = Some("labadmin".into());
    cred.hosts = vec!["*.lab.example".into()];
    let id = store
        .add(cred, &Secret::from_slice(FIXTURE_SECRET.as_bytes()))
        .expect("add");

    // Not vacuous: the index was written into data/, and the secret really is in the (memory) keychain.
    let db = cfg.join(jettyterm_paths::profile_db::FILE_NAME);
    let reopened = CredentialStore::load(db, &keychain).expect("reload");
    assert_eq!(reopened.get(&id).unwrap().label, "Lab admin (fixture)");
    let rec = keychain.get(&id).expect("get").expect("record");
    assert!(contains(rec.expose(), FIXTURE_SECRET.as_bytes()));

    let utf16: Vec<u8> = FIXTURE_SECRET
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let hex: String = FIXTURE_SECRET.bytes().map(|b| format!("{b:02x}")).collect();
    let mut all = Vec::new();
    files(&root, &mut all);
    assert!(!all.is_empty());
    for f in &all {
        let bytes = std::fs::read(f).expect("read");
        for (enc, needle) in [
            ("utf-8", FIXTURE_SECRET.as_bytes()),
            ("utf-16le", utf16.as_slice()),
            ("hex", hex.as_bytes()),
        ] {
            assert!(
                !contains(&bytes, needle),
                "{} holds the fixture secret ({enc})",
                f.display()
            );
        }
    }
}
