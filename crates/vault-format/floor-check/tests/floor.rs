//! The KDF creation floor holds on every write through the public API, built without the test hooks.
//!
//! The weak file is the committed fuzz seed (Argon2id m = 64 KiB, t = 1, password "fuzz"), so this package needs no
//! test-only constructor to get below-floor parameters: it reads them from a file, as an attacker would plant them.

use jettyterm_vault_format::{self as vf, Error, FLOOR_M_KIB, FLOOR_T, KdfParams, OsRng};
use std::time::Duration;

const WEAK: &[u8] = include_bytes!("../../fuzz/seeds/small_params.bin");

/// Set in CI for the standalone run of this package: there the build must not have the hooks.
#[test]
fn built_without_test_hooks_when_required() {
    if std::env::var_os("MYXTERM_REQUIRE_NO_TEST_HOOKS").is_some() {
        assert!(
            !vf::insecure_test_hooks_enabled(),
            "insecure-test-hooks is enabled in this build"
        );
    }
}

#[test]
fn below_floor_params_from_a_file_cannot_be_written() {
    let weak = vf::peek(WEAK).expect("peek").kdf;
    assert!(weak.below_floor());
    assert_eq!((weak.m_kib(), weak.t()), (64, 1));

    let mut rng = OsRng;
    assert_eq!(
        vf::create("a long master password", weak, &mut rng).err(),
        Some(Error::ParamsNotAllowed)
    );

    let (mut vault, payload) = vf::open(WEAK, "fuzz").expect("the weak file still opens");
    assert!(vault.kdf_below_floor());
    let before = vault.info();
    let info_kdf = vault.info().kdf;
    assert_eq!(
        vault
            .rekey("a long master password", info_kdf, &payload, &mut rng)
            .err(),
        Some(Error::ParamsNotAllowed)
    );
    assert_eq!(
        vault.rekey("fuzz", weak, &payload, &mut rng).err(),
        Some(Error::ParamsNotAllowed)
    );
    assert_eq!(vault.info(), before, "a refused rekey changes nothing");
}

#[test]
fn calibration_lifts_weak_params_to_the_floor() {
    let weak = vf::peek(WEAK).expect("peek").kdf;
    for elapsed in [
        Duration::ZERO,
        Duration::from_millis(1),
        Duration::from_secs(5),
    ] {
        let c = weak.calibrated(elapsed);
        assert!(!c.below_floor(), "{c:?}");
        assert!(c.m_kib() >= FLOOR_M_KIB && c.t() >= FLOOR_T);
    }
    // The upgrade path the docs describe: same password, fresh calibrated parameters.
    let mut rng = OsRng;
    let (mut vault, payload) = vf::open(WEAK, "fuzz").expect("open");
    let fresh = KdfParams::LOW_MEMORY.calibrated(Duration::from_secs(1));
    let upgraded = vault
        .rekey("fuzz", fresh, &payload, &mut rng)
        .expect("rekey at the floor");
    let info = vf::peek(&upgraded).expect("peek");
    assert!(!info.kdf.below_floor());
    assert_eq!(&*vf::open(&upgraded, "fuzz").expect("open").1, &*payload);
}

#[test]
fn constructors_never_go_below_the_floor() {
    assert_eq!(
        KdfParams::new(FLOOR_M_KIB - 1, 3, 1).err(),
        Some(Error::ParamsNotAllowed)
    );
    assert_eq!(
        KdfParams::new(FLOOR_M_KIB, FLOOR_T - 1, 1).err(),
        Some(Error::ParamsNotAllowed)
    );
    assert!(!KdfParams::DEFAULT.below_floor());
    assert!(!KdfParams::LOW_MEMORY.below_floor());
}
