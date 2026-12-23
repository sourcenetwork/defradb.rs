//! Whether a node signs the blocks it writes, from what its configuration
//! says about signing and whether its document access control is Vera.
//!
//! A node in Vera mode signs every block it writes, so every surface that
//! builds a node derives the setting here.

/// What a node's configuration says about signing the blocks it writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningChoice {
    /// The configuration does not mention signing.
    Unset,
    /// The configuration turns signing on.
    On,
    /// The configuration turns signing off.
    Off,
}

/// How the calling surface names its two settings, for the refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SigningSettings {
    /// The setting that turns block signing off.
    pub signing: &'static str,
    /// The setting that selects Vera for document access control.
    pub access_control: &'static str,
}

/// Block signing is turned off on a node whose document access control is
/// Vera.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "block signing is turned off by {signing} while {access_control} puts the node in Vera mode: \
     a node in Vera mode signs every block it writes; remove one of the two settings"
)]
pub struct SigningOffInVeraMode {
    /// The setting that turns block signing off.
    pub signing: &'static str,
    /// The setting that selects Vera for document access control.
    pub access_control: &'static str,
}

/// Whether the node signs the blocks it writes. Vera mode turns signing on
/// unless the configuration turns it off, which is refused.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "the one refusal each entry point wraps in a variant of its own error"
    )
)]
pub fn effective_block_signing(
    choice: SigningChoice,
    vera_mode: bool,
    settings: SigningSettings,
) -> Result<bool, SigningOffInVeraMode> {
    match (choice, vera_mode) {
        (SigningChoice::Off, true) => Err(SigningOffInVeraMode {
            signing: settings.signing,
            access_control: settings.access_control,
        }),
        (_, true) => Ok(true),
        (choice, false) => Ok(choice == SigningChoice::On),
    }
}

/// A write asked for no signature (`enableSigning: false`) on a node whose
/// document access control is Vera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "enableSigning: false is refused: this node is in Vera mode and signs every block it writes; \
     leave enableSigning out of the write"
)]
pub struct UnsignedWriteInVeraMode;
