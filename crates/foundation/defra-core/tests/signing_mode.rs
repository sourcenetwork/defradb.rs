use defra_core::signing_mode::{
    effective_block_signing, SigningChoice, SigningOffInVeraMode, SigningSettings,
};

const SETTINGS: SigningSettings = SigningSettings {
    signing: "the signing switch",
    access_control: "the access control setting",
};

#[test]
fn a_node_outside_vera_mode_signs_only_when_signing_is_on() {
    assert_eq!(
        effective_block_signing(SigningChoice::Unset, false, SETTINGS),
        Ok(false)
    );
    assert_eq!(
        effective_block_signing(SigningChoice::On, false, SETTINGS),
        Ok(true)
    );
    assert_eq!(
        effective_block_signing(SigningChoice::Off, false, SETTINGS),
        Ok(false)
    );
}

#[test]
fn a_node_in_vera_mode_signs_whether_or_not_signing_is_set() {
    assert_eq!(
        effective_block_signing(SigningChoice::Unset, true, SETTINGS),
        Ok(true)
    );
    assert_eq!(
        effective_block_signing(SigningChoice::On, true, SETTINGS),
        Ok(true)
    );
}

#[test]
fn signing_off_in_vera_mode_is_refused_naming_both_settings() {
    let refused = effective_block_signing(SigningChoice::Off, true, SETTINGS)
        .expect_err("signing off contradicts Vera mode");
    assert_eq!(
        refused,
        SigningOffInVeraMode {
            signing: "the signing switch",
            access_control: "the access control setting",
        }
    );
    assert_eq!(
        refused.to_string(),
        "block signing is turned off by the signing switch while the access control setting \
         puts the node in Vera mode: a node in Vera mode signs every block it writes; remove \
         one of the two settings"
    );
}
